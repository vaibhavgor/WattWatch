use crate::config::{AppConfig, OptimizationMode, ProfileSettings};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;

#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
}

#[link(name = "user32")]
extern "system" {
    fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount() -> u32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn QueryFullProcessImageNameW(
        h_process: *mut c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHQueryUserNotificationState(pquns: *mut i32) -> i32;
}

/// Exact seconds since the user last moved the mouse or pressed a key (Win32 `GetLastInputInfo`).
pub fn user_idle_seconds() -> f64 {
    let mut info = LastInputInfo {
        cb_size: std::mem::size_of::<LastInputInfo>() as u32,
        dw_time: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0.0;
    }
    let now = unsafe { GetTickCount() };
    let elapsed_ms = now.wrapping_sub(info.dw_time);
    elapsed_ms as f64 / 1000.0
}

/// Detects whether a game is currently active with near-zero CPU cost:
/// 1. Fullscreen DirectX/Vulkan/OpenGL app (`SHQueryUserNotificationState`)
/// 2. Foreground window executable path inside Steam / Epic / Xbox / Riot / GOG / Ubisoft game folders
/// 3. User-configured custom game `.exe` names
pub fn detect_active_game(custom_exes_csv: &str) -> Option<String> {
    // Check foreground window FIRST so fullscreen browsers/videos/editors never trigger Gaming mode
    let fg_path = foreground_exe_path();
    if let Some(ref path) = fg_path {
        let lower_name = exe_file_name(path).to_lowercase();
        let is_non_game = matches!(
            lower_name.as_str(),
            "explorer.exe"
                | "chrome.exe"
                | "msedge.exe"
                | "firefox.exe"
                | "brave.exe"
                | "opera.exe"
                | "vivaldi.exe"
                | "code.exe"
                | "wattwatch.exe"
                | "windowsterminal.exe"
                | "powershell.exe"
                | "cmd.exe"
                | "discord.exe"
                | "spotify.exe"
                | "vlc.exe"
                | "mpv.exe"
                | "obs64.exe"
                | "steam.exe"
                | "steamwebhelper.exe"
                | "epicgameslauncher.exe"
                | "riotclientservices.exe"
                | "riotclientux.exe"
                | "galaxyclient.exe"
                | "upc.exe"
                | "eadesktop.exe"
                | "battle.net.exe"
        );
        if is_non_game {
            return None;
        }
        // Skip crash reporters, overlays, updaters, and anti-cheat splash windows
        let helper_markers = [
            "crashhandler",
            "crashreporter",
            "errorreporter",
            "gameoverlayui",
            "unrealcefsubprocess",
            "unitycrashhandler",
            "easyanticheat",
            "battleye",
            "vcredist",
            "dxsetup",
            "updater",
            "launcher.exe",
        ];
        if helper_markers.iter().any(|m| lower_name.contains(m)) {
            return None;
        }
    }

    // 1. Fullscreen exclusive D3D game (non-ignored foreground app)
    let mut state: i32 = 0;
    if unsafe { SHQueryUserNotificationState(&mut state) } == 0
        && state == QUNS_RUNNING_D3D_FULL_SCREEN
    {
        if let Some(fg) = fg_path {
            return Some(exe_file_name(&fg));
        }
        return Some("Fullscreen 3D Game".to_string());
    }

    // 2. Check foreground window executable path/name
    let path = fg_path?;
    let lower_path = path.to_lowercase();
    let lower_name = exe_file_name(&path).to_lowercase();

    // User custom exe list
    for raw in custom_exes_csv.split(',') {
        let entry = raw.trim().to_lowercase();
        if !entry.is_empty() && (lower_name == entry || lower_name.contains(&entry)) {
            return Some(exe_file_name(&path));
        }
    }

    // Common game store install paths (catches windowed & borderless games automatically!)
    let game_path_markers = [
        "\\steamapps\\common\\",
        "\\epic games\\",
        "\\riot games\\",
        "\\xboxgames\\",
        "\\gog galaxy\\games\\",
        "\\ubisoft game launcher\\games\\",
        "\\ea games\\",
        "\\battle.net\\",
        "\\rockstar games\\",
    ];
    if game_path_markers.iter().any(|m| lower_path.contains(m)) {
        return Some(exe_file_name(&path));
    }

    None
}

fn foreground_exe_path() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid <= 4 {
        return None;
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 512];
    let mut size = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) };
    unsafe {
        let _ = CloseHandle(h);
    }
    if ok != 0 && size > 0 {
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    } else {
        None
    }
}

fn exe_file_name(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_string()
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SUB_PROCESSOR: &str = "54533251-82be-4824-96c1-47b60b740d00";
const PROCTHROTTLEMIN: &str = "893dee8e-2bef-41e0-89c6-b55d0929964c";
const PROCTHROTTLEMAX: &str = "bc5038f7-23e0-4960-96da-33abaf5935ec";
const PERFBOOSTMODE: &str = "be337238-0d82-4146-a960-4f3749d470c7";
const SUB_PCIEXPRESS: &str = "501a4d13-42af-4429-9fd1-a8218c268e20";
const PCIE_ASPM: &str = "ee12f906-d277-404b-b6da-e5fa1a576df5";

#[derive(Debug, Clone)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

pub fn list_power_plans() -> Vec<PowerPlan> {
    let output = Command::new("powercfg")
        .args(["/list"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut plans = Vec::new();

    for line in text.lines() {
        let Some(idx) = line.find("GUID:") else {
            continue;
        };
        let rest = line[idx + 5..].trim();
        let mut parts = rest.split_whitespace();
        let Some(guid) = parts.next() else {
            continue;
        };
        let active = line.trim_end().ends_with('*');
        let name = if let (Some(s), Some(e)) = (line.find('('), line.rfind(')')) {
            if e > s {
                line[s + 1..e].trim().to_string()
            } else {
                guid.to_string()
            }
        } else {
            guid.to_string()
        };

        plans.push(PowerPlan {
            guid: guid.to_string(),
            name,
            active,
        });
    }
    plans
}

pub fn set_active_plan(guid: &str) -> Result<(), String> {
    let out = Command::new("powercfg")
        .args(["/setactive", guid])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to run powercfg: {e}"))?;

    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn set_cpu_ac_setting(subgroup: &str, setting: &str, value: u32) -> Result<(), String> {
    let val_str = value.to_string();
    let out = Command::new("powercfg")
        .args(["/setacvalueindex", "SCHEME_CURRENT", subgroup, setting, &val_str])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to run powercfg: {e}"))?;

    if out.status.success() {
        // Re-activate current scheme so changes take effect immediately
        let _ = Command::new("powercfg")
            .args(["/setactive", "SCHEME_CURRENT"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn boost_mode_label(mode: u8) -> &'static str {
    match mode {
        0 => "Disabled",
        1 => "Enabled",
        2 => "Aggressive",
        3 => "Efficient Enabled",
        4 => "Efficient Aggressive",
        _ => "Enabled",
    }
}

pub fn aspm_label(mode: u8) -> &'static str {
    match mode {
        0 => "Off (Max Perf)",
        1 => "Moderate Savings",
        2 => "Max Savings",
        _ => "Moderate Savings",
    }
}

/// Returns a concise Ryzen 7 9700X description and tier tag for known Windows & custom plans.
pub fn plan_description(name: &str) -> (&'static str, &'static str) {
    let lower = name.to_lowercase();
    if lower.contains("power saver") {
        ("Lowest idle power & electricity cost; best for browsing/downloads.", "ECO")
    } else if lower.contains("balanced") {
        ("Recommended by AMD for Zen 5 — CPPC2 + deep sleep + instant boost.", "BEST")
    } else if lower.contains("exm") {
        ("Dynamic CPU min, unparks cores, lowers gaming latency (22 tweaks).", "GAMING")
    } else if lower.contains("nexus") {
        ("Dynamic CPU min + Aggressive boost, unparks cores (23 tweaks).", "GAMING")
    } else if lower.contains("sapphire") {
        ("SapphireOS gaming plan — dynamic CPU min + Aggressive boost (39 tweaks).", "GAMING")
    } else if lower.contains("ancel") {
        ("Pins CPU min at 100% — lowest transition lag, higher idle watts.", "HIGH W")
    } else if lower.contains("high performance") {
        ("Stock Windows High Perf — higher idle clocks/power than Balanced.", "HIGH W")
    } else if lower.contains("ultimate") {
        ("Workstation plan — max idle power, negligible FPS gain on Zen 5.", "HIGH W")
    } else if lower.contains("powerx") {
        ("Warning: plan warns of potential BSOD on some AMD CPUs.", "AVOID")
    } else {
        ("Custom Windows power scheme.", "PLAN")
    }
}

/// Applies a profile's Windows Power Plan, CPU throttle/boost, and PCIe ASPM settings.
/// Optionally returns a GPU power limit target if `apply_gpu_limit` is enabled.
pub fn apply_profile(
    mode: OptimizationMode,
    profile: &ProfileSettings,
    available_plans: &[PowerPlan],
) -> Result<(String, Option<u32>), String> {
    let mut notes = Vec::new();

    // Pick exact GUID if present, otherwise match by mode keyword
    let chosen_guid = if available_plans
        .iter()
        .any(|p| p.guid.eq_ignore_ascii_case(&profile.preferred_plan_guid))
    {
        Some(profile.preferred_plan_guid.clone())
    } else {
        let keyword = match mode {
            OptimizationMode::Eco => "power saver",
            OptimizationMode::Balanced | OptimizationMode::Performance | OptimizationMode::Custom => {
                "balanced"
            }
        };
        available_plans
            .iter()
            .find(|p| p.name.to_lowercase().contains(keyword))
            .map(|p| p.guid.clone())
    };

    if let Some(guid) = chosen_guid {
        if let Err(e) = set_active_plan(&guid) {
            notes.push(format!("plan: {e}"));
        } else if let Some(plan) = available_plans.iter().find(|p| p.guid == guid) {
            notes.push(format!("plan: {}", plan.name));
        }
    }

    let min_pct = profile.cpu_min_pct.min(100) as u32;
    let max_pct = profile.cpu_max_pct.clamp(min_pct as u8, 100) as u32;
    let _ = set_cpu_ac_setting(SUB_PROCESSOR, PROCTHROTTLEMIN, min_pct);
    let _ = set_cpu_ac_setting(SUB_PROCESSOR, PROCTHROTTLEMAX, max_pct);
    let _ = set_cpu_ac_setting(SUB_PROCESSOR, PERFBOOSTMODE, profile.cpu_boost_mode.min(4) as u32);
    let _ = set_cpu_ac_setting(SUB_PCIEXPRESS, PCIE_ASPM, profile.pcie_aspm.min(2) as u32);
    notes.push(format!("CPU {min_pct}%–{max_pct}%"));
    notes.push(format!("ASPM: {}", aspm_label(profile.pcie_aspm)));

    let gpu_target = if profile.gpu_power_limit_w > 0 {
        Some(profile.gpu_power_limit_w)
    } else {
        None
    };

    Ok((
        format!("Applied {} ({})", mode.label(), notes.join(", ")),
        gpu_target,
    ))
}

/// Evaluates smart Auto-Optimizer rules (Game Detect / Input Idle / Active Work).
#[derive(Debug, Default)]
pub struct AutoOptimizerState {
    pub idle_elapsed_secs: f64,
    pub heavy_elapsed_secs: f64,
    pub game_confirm_secs: f64,
    pub game_grace_secs: f64,
    pub cooldown_secs: f64,
    pub detected_game: Option<String>,
}

impl AutoOptimizerState {
    /// Clears transient load/game timers after a manual user mode switch.
    pub fn on_manual_mode_change(&mut self) {
        self.heavy_elapsed_secs = 0.0;
        self.game_confirm_secs = 0.0;
        self.game_grace_secs = 0.0;
        self.detected_game = None;
        self.cooldown_secs = 25.0;
    }

    pub fn evaluate(
        &mut self,
        dt: f64,
        cfg: &AppConfig,
        cpu_pct: f32,
        gpu_pct: f32,
        gpu_watts: f64,
        is_peak_tariff: bool,
    ) -> Option<(OptimizationMode, String)> {
        if !cfg.auto_opt.enabled {
            self.idle_elapsed_secs = 0.0;
            self.heavy_elapsed_secs = 0.0;
            self.game_confirm_secs = 0.0;
            self.game_grace_secs = 0.0;
            self.detected_game = None;
            return None;
        }

        if self.cooldown_secs > 0.0 {
            self.cooldown_secs = (self.cooldown_secs - dt).max(0.0);
        }

        // 1. Game detection (non-ignored D3D fullscreen / game store path / custom exe)
        let game_now = if cfg.auto_opt.detect_games {
            detect_active_game(&cfg.auto_opt.custom_game_exes)
        } else {
            None
        };
        if let Some(ref g) = game_now {
            self.game_confirm_secs = (self.game_confirm_secs + dt).min(10.0);
            if self.game_confirm_secs >= 2.0 {
                self.detected_game = Some(g.clone());
                self.game_grace_secs = 12.0; // Hold gaming mode for 12s during alt-tab
            }
        } else {
            self.game_confirm_secs = 0.0;
            if self.game_grace_secs > 0.0 {
                self.game_grace_secs = (self.game_grace_secs - dt).max(0.0);
                if self.game_grace_secs == 0.0 {
                    self.detected_game = None;
                }
            }
        }
        let in_game = self.detected_game.is_some();

        // 2. Heavy GPU/CPU load detection (capped & requires real GPU wattage so video decode doesn't false-trigger)
        let gpu_really_heavy = gpu_pct >= cfg.auto_opt.heavy_gpu_pct && gpu_watts >= 45.0;
        let is_heavy = cpu_pct >= cfg.auto_opt.heavy_cpu_pct || gpu_really_heavy;
        if is_heavy {
            self.heavy_elapsed_secs = (self.heavy_elapsed_secs + dt).min(30.0);
        } else {
            self.heavy_elapsed_secs = (self.heavy_elapsed_secs - dt * 2.0).max(0.0);
        }

        // 3. Real human idle detection (GetLastInputInfo + low GPU/CPU guard for video playback)
        let input_idle = if cfg.auto_opt.idle_uses_input_timer {
            user_idle_seconds()
        } else {
            self.idle_elapsed_secs
        };
        let low_load = cpu_pct <= cfg.auto_opt.idle_cpu_threshold_pct && gpu_pct < 20.0;
        if cfg.auto_opt.idle_uses_input_timer {
            if low_load && !in_game {
                self.idle_elapsed_secs = input_idle;
            } else {
                self.idle_elapsed_secs = 0.0;
            }
        } else if low_load && !in_game {
            self.idle_elapsed_secs += dt;
        } else {
            self.idle_elapsed_secs = 0.0;
        }

        // INSTANT wake-up: if currently in Eco and user moves mouse / types again, snap straight to Balanced!
        if cfg.active_mode == OptimizationMode::Eco
            && !in_game
            && cfg.auto_opt.idle_uses_input_timer
            && input_idle < 2.0
            && !(cfg.auto_opt.eco_on_peak_tariff && is_peak_tariff)
        {
            self.cooldown_secs = 6.0;
            return Some((OptimizationMode::Balanced, "user active again".to_string()));
        }

        if self.cooldown_secs > 0.0 {
            return None;
        }

        // Priority A: Gaming app detected -> Performance / Gaming plan
        if in_game && cfg.active_mode != OptimizationMode::Performance {
            let name = self
                .detected_game
                .clone()
                .unwrap_or_else(|| "game".to_string());
            self.cooldown_secs = 10.0;
            return Some((OptimizationMode::Performance, format!("game detected: {name}")));
        }

        // Priority B: Sustained heavy CPU/GPU load right now -> Performance
        if cfg.auto_opt.boost_on_heavy_load
            && is_heavy
            && self.heavy_elapsed_secs >= 8.0
            && cfg.active_mode != OptimizationMode::Performance
        {
            self.cooldown_secs = 15.0;
            return Some((
                OptimizationMode::Performance,
                format!("heavy load (CPU {cpu_pct:.0}%, GPU {gpu_pct:.0}% @ {gpu_watts:.0}W)"),
            ));
        }

        // Priority C: User idle for N seconds -> Eco (Power saver)
        if cfg.auto_opt.eco_on_idle
            && !in_game
            && self.idle_elapsed_secs >= cfg.auto_opt.idle_seconds as f64
            && cfg.active_mode != OptimizationMode::Eco
        {
            self.cooldown_secs = 10.0;
            return Some((OptimizationMode::Eco, "system idle".to_string()));
        }

        // Priority D: Peak electricity tariff (only when not gaming or heavy load)
        if cfg.auto_opt.eco_on_peak_tariff
            && is_peak_tariff
            && !in_game
            && !is_heavy
            && cfg.active_mode != OptimizationMode::Eco
        {
            self.cooldown_secs = 20.0;
            return Some((OptimizationMode::Eco, "peak electricity rate".to_string()));
        }

        // Priority E: Game exited & load subsided -> back to Balanced
        if !in_game
            && !is_heavy
            && self.idle_elapsed_secs < cfg.auto_opt.idle_seconds as f64
            && !(cfg.auto_opt.eco_on_peak_tariff && is_peak_tariff)
            && cfg.active_mode == OptimizationMode::Performance
        {
            self.heavy_elapsed_secs = 0.0;
            self.cooldown_secs = 10.0;
            return Some((OptimizationMode::Balanced, "back to normal work".to_string()));
        }

        None
    }
}
