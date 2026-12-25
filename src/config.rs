use chrono::{Local, Timelike};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub fn app_data_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("WattWatch")
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn history_path() -> PathBuf {
    app_data_dir().join("history.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptimizationMode {
    Eco,
    Balanced,
    Performance,
    Custom,
}

impl OptimizationMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Eco => "Eco",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
            Self::Custom => "Custom",
        }
    }

    pub fn short_desc(self) -> &'static str {
        match self {
            Self::Eco => "Lowest wattage & cost",
            Self::Balanced => "Smart daily efficiency",
            Self::Performance => "Max CPU & GPU headroom",
            Self::Custom => "Your custom tuning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayIconStyle {
    WattsBadge,
    LoadRing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RateMode {
    TieredSlabs,
    Flat,
    TimeOfUse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TariffSlab {
    pub upto_kwh: Option<f64>,
    pub rate_per_kwh: f64,
}

fn default_billing_day() -> u8 {
    1
}

fn default_true() -> bool {
    true
}

fn default_slab_margin() -> f64 {
    15.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TieredSlabConfig {
    /// Generic progressive monthly consumption slabs (fully user-configurable)
    pub slabs: Vec<TariffSlab>,
    /// Optional delivery / wheeling fee per kWh
    pub wheeling_per_kwh: f64,
    /// Optional variable fuel / surcharge adjustment per kWh
    pub fac_per_kwh: f64,
    /// Optional electricity tax / duty percentage
    pub duty_pct: f64,
    /// true = uses three-phase/high fixed charge, false = uses standard fixed charge
    pub three_phase: bool,
    pub single_phase_fixed: f64,
    pub three_phase_fixed: f64,
    /// Estimated total monthly household usage (used to determine marginal slab for PC draw)
    pub household_monthly_kwh: f64,
    /// Day of month when billing cycle starts (1..=28)
    #[serde(default = "default_billing_day")]
    pub billing_cycle_day: u8,
    /// Alert when household consumption nears the next slab boundary
    #[serde(default = "default_true")]
    pub slab_alert_enabled: bool,
    #[serde(default = "default_slab_margin")]
    pub slab_alert_margin_kwh: f64,
}

impl Default for TieredSlabConfig {
    fn default() -> Self {
        Self {
            slabs: vec![
                TariffSlab {
                    upto_kwh: Some(100.0),
                    rate_per_kwh: 0.10,
                },
                TariffSlab {
                    upto_kwh: Some(300.0),
                    rate_per_kwh: 0.15,
                },
                TariffSlab {
                    upto_kwh: Some(500.0),
                    rate_per_kwh: 0.22,
                },
                TariffSlab {
                    upto_kwh: None,
                    rate_per_kwh: 0.30,
                },
            ],
            wheeling_per_kwh: 0.0,
            fac_per_kwh: 0.0,
            duty_pct: 0.0,
            three_phase: false,
            single_phase_fixed: 0.0,
            three_phase_fixed: 0.0,
            household_monthly_kwh: 200.0,
            billing_cycle_day: 1,
            slab_alert_enabled: true,
            slab_alert_margin_kwh: 15.0,
        }
    }
}

impl TieredSlabConfig {
    pub fn fixed_charge(&self) -> f64 {
        if self.three_phase {
            self.three_phase_fixed
        } else {
            self.single_phase_fixed
        }
    }

    /// Returns the base energy rate per kWh for the given monthly consumption position.
    pub fn slab_energy_rate(&self, monthly_kwh: f64) -> f64 {
        for s in &self.slabs {
            match s.upto_kwh {
                Some(limit) if monthly_kwh <= limit => return s.rate_per_kwh,
                None => return s.rate_per_kwh,
                _ => {}
            }
        }
        self.slabs.last().map(|s| s.rate_per_kwh).unwrap_or(0.15)
    }

    /// Effective marginal cost per extra kWh (energy + delivery + surcharge) * (1 + tax%).
    pub fn marginal_effective_rate(&self, monthly_kwh: f64) -> f64 {
        let energy = self.slab_energy_rate(monthly_kwh);
        let subtotal = energy + self.wheeling_per_kwh.max(0.0) + self.fac_per_kwh;
        (subtotal * (1.0 + self.duty_pct.max(0.0) / 100.0)).max(0.0)
    }

    /// Returns a readable label of the active consumption slab.
    pub fn active_slab_label(&self, monthly_kwh: f64) -> &'static str {
        if monthly_kwh <= 100.0 {
            "0–100 u"
        } else if monthly_kwh <= 300.0 {
            "101–300 u"
        } else if monthly_kwh <= 500.0 {
            "301–500 u"
        } else {
            ">500 u"
        }
    }

    /// Returns `(next_boundary_kwh, units_remaining, next_energy_rate)` if approaching a higher slab.
    pub fn next_slab_warning(&self, monthly_kwh: f64) -> Option<(f64, f64, f64)> {
        if !self.slab_alert_enabled {
            return None;
        }
        for i in 0..self.slabs.len().saturating_sub(1) {
            if let Some(limit) = self.slabs[i].upto_kwh {
                if monthly_kwh < limit {
                    let rem = limit - monthly_kwh;
                    if rem <= self.slab_alert_margin_kwh {
                        return Some((limit, rem, self.slabs[i + 1].rate_per_kwh));
                    }
                    return None;
                }
            }
        }
        None
    }

    /// Full progressive monthly bill breakdown: (energy, delivery_surcharge, fixed, tax, total).
    pub fn estimate_bill(&self, total_kwh: f64) -> (f64, f64, f64, f64, f64) {
        let mut remaining = total_kwh.max(0.0);
        let mut prev_limit = 0.0;
        let mut energy = 0.0;

        for slab in &self.slabs {
            if remaining <= 0.0 {
                break;
            }
            let take = match slab.upto_kwh {
                Some(limit) => (limit - prev_limit).max(0.0).min(remaining),
                None => remaining,
            };
            energy += take * slab.rate_per_kwh.max(0.0);
            remaining -= take;
            if let Some(limit) = slab.upto_kwh {
                prev_limit = limit;
            }
        }

        let wheeling_fac = total_kwh.max(0.0) * (self.wheeling_per_kwh.max(0.0) + self.fac_per_kwh);
        let fixed = self.fixed_charge().max(0.0);
        let duty = (energy + wheeling_fac + fixed) * (self.duty_pct.max(0.0) / 100.0);
        let total = energy + wheeling_fac + fixed + duty;
        (energy, wheeling_fac, fixed, duty, total)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TariffConfig {
    pub currency_symbol: String,
    pub currency_code: String,
    pub mode: RateMode,
    /// Optional user-configurable progressive tiered slab tariff
    pub tiered: TieredSlabConfig,
    /// Flat rate per kWh
    pub flat_rate: f64,
    /// Time-of-use off-peak rate per kWh
    pub off_peak_rate: f64,
    /// Time-of-use peak rate per kWh
    pub peak_rate: f64,
    /// Peak window start hour (0..=23, local time)
    pub peak_start_hour: u8,
    /// Peak window end hour (0..=23, local time, exclusive; may wrap past midnight)
    pub peak_end_hour: u8,
    /// Optional monthly fixed meter charge (used in Flat/ToU modes)
    pub fixed_monthly_charge: f64,
    /// Optional monthly budget target in selected currency
    pub monthly_budget: f64,
}

impl Default for TariffConfig {
    fn default() -> Self {
        Self {
            currency_symbol: "$".to_string(),
            currency_code: "USD".to_string(),
            mode: RateMode::Flat,
            tiered: TieredSlabConfig::default(),
            flat_rate: 0.15,
            off_peak_rate: 0.10,
            peak_rate: 0.25,
            peak_start_hour: 18,
            peak_end_hour: 22,
            fixed_monthly_charge: 0.0,
            monthly_budget: 50.0,
        }
    }
}

impl TariffConfig {
    pub fn is_peak_hour(&self, hour: u8) -> bool {
        let s = self.peak_start_hour % 24;
        let e = self.peak_end_hour % 24;
        if s == e {
            return false;
        }
        if s < e {
            hour >= s && hour < e
        } else {
            hour >= s || hour < e
        }
    }

    pub fn current_rate(&self) -> (f64, bool) {
        match self.mode {
            RateMode::TieredSlabs => {
                let rate = self
                    .tiered
                    .marginal_effective_rate(self.tiered.household_monthly_kwh);
                (rate, false)
            }
            RateMode::Flat => (self.flat_rate.max(0.0), false),
            RateMode::TimeOfUse => {
                let hour = Local::now().hour() as u8;
                let peak = self.is_peak_hour(hour);
                let rate = if peak {
                    self.peak_rate
                } else {
                    self.off_peak_rate
                };
                (rate.max(0.0), peak)
            }
        }
    }

    pub fn mode_badge(&self) -> &'static str {
        match self.mode {
            RateMode::TieredSlabs => "TIERED SLABS",
            RateMode::Flat => "FLAT RATE",
            RateMode::TimeOfUse => "TOU RATE",
        }
    }

    pub fn format_money(&self, amount: f64) -> String {
        if amount.abs() >= 100.0 {
            format!("{}{:.0}", self.currency_symbol, amount)
        } else if amount.abs() >= 10.0 {
            format!("{}{:.2}", self.currency_symbol, amount)
        } else {
            format!("{}{:.3}", self.currency_symbol, amount)
        }
    }

    pub fn format_money_2dp(&self, amount: f64) -> String {
        format!("{}{:.2}", self.currency_symbol, amount)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSettings {
    /// Preferred Windows power plan name match or GUID substring
    pub preferred_plan_guid: String,
    pub cpu_min_pct: u8,
    pub cpu_max_pct: u8,
    /// Windows PERFBOOSTMODE: 0=Disabled, 1=Enabled, 2=Aggressive, 3=Efficient Enabled, 4=Efficient Aggressive
    pub cpu_boost_mode: u8,
    /// PCIe Link State Power Management (ASPM): 0=Off, 1=Moderate, 2=Maximum
    #[serde(default)]
    pub pcie_aspm: u8,
    /// Optional NVIDIA GPU power limit in watts (0 = unchanged)
    pub gpu_power_limit_w: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfilesConfig {
    pub eco: ProfileSettings,
    pub balanced: ProfileSettings,
    pub performance: ProfileSettings,
    pub custom: ProfileSettings,
}

impl Default for ProfilesConfig {
    fn default() -> Self {
        Self {
            // Default balanced presets for modern desktop CPUs & GPUs
            eco: ProfileSettings {
                preferred_plan_guid: "a1841308-3541-4fab-bc81-f71556f20b4a".to_string(),
                cpu_min_pct: 5,
                cpu_max_pct: 65,
                cpu_boost_mode: 0,
                pcie_aspm: 2,
                gpu_power_limit_w: 100,
            },
            balanced: ProfileSettings {
                preferred_plan_guid: "381b4222-f694-41f0-9685-ff5bb260df2e".to_string(),
                cpu_min_pct: 5,
                cpu_max_pct: 100,
                cpu_boost_mode: 3,
                pcie_aspm: 1,
                gpu_power_limit_w: 150,
            },
            performance: ProfileSettings {
                // Uses Balanced (AMD Zen 5 recommended for CPPC2) with Aggressive boost & full GPU headroom
                preferred_plan_guid: "381b4222-f694-41f0-9685-ff5bb260df2e".to_string(),
                cpu_min_pct: 5,
                cpu_max_pct: 100,
                cpu_boost_mode: 2,
                pcie_aspm: 0,
                gpu_power_limit_w: 170,
            },
            custom: ProfileSettings {
                preferred_plan_guid: "381b4222-f694-41f0-9685-ff5bb260df2e".to_string(),
                cpu_min_pct: 5,
                cpu_max_pct: 95,
                cpu_boost_mode: 1,
                pcie_aspm: 1,
                gpu_power_limit_w: 140,
            },
        }
    }
}

impl ProfilesConfig {
    pub fn get(&self, mode: OptimizationMode) -> &ProfileSettings {
        match mode {
            OptimizationMode::Eco => &self.eco,
            OptimizationMode::Balanced => &self.balanced,
            OptimizationMode::Performance => &self.performance,
            OptimizationMode::Custom => &self.custom,
        }
    }

    pub fn get_mut(&mut self, mode: OptimizationMode) -> &mut ProfileSettings {
        match mode {
            OptimizationMode::Eco => &mut self.eco,
            OptimizationMode::Balanced => &mut self.balanced,
            OptimizationMode::Performance => &mut self.performance,
            OptimizationMode::Custom => &mut self.custom,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameProfile {
    pub exe_name: String,
    pub plan_guid: String,
    pub gpu_limit_w: u32,
}

fn default_gaming_plan() -> String {
    // EXM Free Power Plan V6 (dynamic CPU_MIN, unparked cores, low latency)
    "20a5b51b-6124-4bf2-a40c-6fa8c6f1a075".to_string()
}

fn default_game_gpu_pct() -> f32 {
    45.0
}

fn default_eco_hz() -> u32 {
    60
}

fn default_gpu_temp_alert() -> f32 {
    83.0
}

fn default_baseline_delta() -> f64 {
    18.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoOptimizerConfig {
    pub enabled: bool,
    /// Auto-detect games via fullscreen D3D, foreground game install path, GPU load, or custom exes
    #[serde(default = "default_true")]
    pub detect_games: bool,
    /// Windows power plan GUID to activate when gaming (e.g. EXM Free / Nexus / Sapphire)
    #[serde(default = "default_gaming_plan")]
    pub gaming_plan_guid: String,
    /// Per-game override profiles (exe name -> plan GUID + optional GPU limit)
    #[serde(default)]
    pub game_profiles: Vec<GameProfile>,
    /// Use Win32 GetLastInputInfo (mouse/keyboard idle) to switch to Eco & wake instantly to Balanced
    #[serde(default = "default_true")]
    pub idle_uses_input_timer: bool,
    /// Optional comma-separated custom game executable names (e.g. "javaw.exe, game.exe")
    #[serde(default)]
    pub custom_game_exes: String,
    /// Switch monitor refresh rate to Eco Hz when idle and restore max Hz on Balanced/Gaming
    #[serde(default)]
    pub switch_refresh_rate: bool,
    #[serde(default = "default_eco_hz")]
    pub eco_refresh_hz: u32,
    /// 0 = auto-detect highest supported refresh rate
    #[serde(default)]
    pub active_refresh_hz: u32,
    /// Enable global Ctrl+Alt+P hotkey to cycle Eco -> Balanced -> Performance
    #[serde(default = "default_true")]
    pub hotkey_enabled: bool,
    /// Alert when GPU temperature stays above this threshold (°C; 0 = disabled)
    #[serde(default = "default_gpu_temp_alert")]
    pub gpu_temp_alert_c: f32,
    /// Switch to Eco when peak electricity tariff is active (unless gaming/heavy load)
    pub eco_on_peak_tariff: bool,
    /// Switch to Eco after system stays idle for N seconds
    pub eco_on_idle: bool,
    pub idle_seconds: u32,
    pub idle_cpu_threshold_pct: f32,
    /// Switch to Performance/Gaming when GPU or CPU load exceeds threshold
    pub boost_on_heavy_load: bool,
    pub heavy_cpu_pct: f32,
    #[serde(default = "default_game_gpu_pct")]
    pub heavy_gpu_pct: f32,
    /// Automatically apply GPU power limit when switching profiles (requires Administrator)
    pub apply_gpu_limit: bool,
}

impl Default for AutoOptimizerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            detect_games: true,
            gaming_plan_guid: default_gaming_plan(),
            game_profiles: Vec::new(),
            idle_uses_input_timer: true,
            custom_game_exes: String::new(),
            switch_refresh_rate: false,
            eco_refresh_hz: 60,
            active_refresh_hz: 0,
            hotkey_enabled: true,
            gpu_temp_alert_c: 83.0,
            eco_on_peak_tariff: true,
            eco_on_idle: true,
            idle_seconds: 120,
            idle_cpu_threshold_pct: 20.0,
            boost_on_heavy_load: true,
            heavy_cpu_pct: 70.0,
            heavy_gpu_pct: 45.0,
            apply_gpu_limit: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub active_mode: OptimizationMode,
    pub tariff: TariffConfig,
    pub profiles: ProfilesConfig,
    pub auto_opt: AutoOptimizerConfig,
    /// Non-CPU/GPU base platform draw in watts (motherboard, RAM, NVMe, fans, AIO, RGB)
    pub base_overhead_w: f64,
    /// Estimated PSU AC-to-DC efficiency percentage (50..=99)
    pub psu_efficiency_pct: f64,
    /// Optional fallback CPU TDP in watts when RAPL energy counter is unavailable
    pub cpu_fallback_tdp_w: f64,
    /// Assumed extra watts if left permanently on ANCEL / High Performance (for ₹ savings estimate)
    #[serde(default = "default_baseline_delta")]
    pub baseline_extra_w: f64,
    /// Sensor polling interval in milliseconds
    pub poll_interval_ms: u64,
    pub tray_icon_style: TrayIconStyle,
    pub start_minimized: bool,
    pub start_with_windows: bool,
    pub keep_window_on_top: bool,
    /// Anchor popup window above taskbar bottom-right and auto-close when clicking outside
    #[serde(default = "default_true")]
    pub anchor_to_tray: bool,
    #[serde(default)]
    pub auto_close_on_blur: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_mode: OptimizationMode::Balanced,
            tariff: TariffConfig::default(),
            profiles: ProfilesConfig::default(),
            auto_opt: AutoOptimizerConfig::default(),
            base_overhead_w: 35.0,
            psu_efficiency_pct: 90.0,
            cpu_fallback_tdp_w: 65.0,
            baseline_extra_w: 18.0,
            poll_interval_ms: 1000,
            tray_icon_style: TrayIconStyle::WattsBadge,
            start_minimized: false,
            start_with_windows: false,
            keep_window_on_top: false,
            anchor_to_tray: true,
            auto_close_on_blur: false,
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = app_data_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        fs::write(config_path(), json).map_err(|e| format!("Failed to write config: {e}"))
    }
}
