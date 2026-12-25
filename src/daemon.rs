//! Ultra-low-RAM native Win32 taskbar/tray daemon (`wattwatch.exe --tray`).
//! Never initializes OpenGL, `eframe`, `winit`, or `accesskit` — runs at ~2 MB Working Set.

use crate::config::{AppConfig, OptimizationMode, RateMode};
use crate::display;
use crate::history::EnergyHistory;
use crate::ipc::{take_command, write_live_snapshot, DaemonCommand};
use crate::optimizer::{apply_profile, list_power_plans, AutoOptimizerState};
use crate::sensors::{gpu_nvml, TelemetryHandle};
use crate::startup;
use crate::tray::{TrayAction, TrayHandle};
use crate::win_util;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WM_TIMER: u32 = 0x0113;
const WM_HOTKEY: u32 = 0x0312;
const WM_QUIT: u32 = 0x0012;
const TIMER_ID: usize = 1;
const HOTKEY_ID: i32 = 1001;
const MOD_ALT: u32 = 0x0001;
const MOD_CONTROL: u32 = 0x0002;
const VK_P: u32 = 0x50;
const MB_ICONWARNING: u32 = 0x0000_0030;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut std::ffi::c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[link(name = "user32")]
extern "system" {
    fn SetTimer(
        h_wnd: *mut std::ffi::c_void,
        n_id_event: usize,
        u_elapse: u32,
        lp_timer_func: usize,
    ) -> usize;
    fn KillTimer(h_wnd: *mut std::ffi::c_void, u_id_event: usize) -> i32;
    fn RegisterHotKey(
        h_wnd: *mut std::ffi::c_void,
        id: i32,
        fs_modifiers: u32,
        vk: u32,
    ) -> i32;
    fn UnregisterHotKey(h_wnd: *mut std::ffi::c_void, id: i32) -> i32;
    fn MessageBeep(u_type: u32) -> i32;
    fn GetMessageW(
        lp_msg: *mut Msg,
        h_wnd: *mut std::ffi::c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
}

pub fn spawn_ui_window() {
    let existing = win_util::find_app_window();
    if existing != 0 {
        win_util::show_and_focus(existing);
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe)
            .arg("--ui")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

pub fn run_daemon() {
    let mut config = AppConfig::load();
    config.start_with_windows = startup::is_enabled() || startup::is_elevated_task_installed();
    let history = EnergyHistory::load();
    let mut plans = list_power_plans();

    // Capture monitor's default max Hz so Eco->Balanced/Gaming restores it reliably
    let detected_max_hz = display::supported_refresh_rates()
        .into_iter()
        .max()
        .or_else(display::current_refresh_hz)
        .unwrap_or(60);

    let mut tray = match TrayHandle::new_daemon(
        config.active_mode,
        config.auto_opt.enabled,
        config.start_with_windows,
        config.tray_icon_style,
    ) {
        Ok(t) => t,
        Err(_) => return,
    };

    let mut hotkey_registered = false;
    if config.auto_opt.hotkey_enabled {
        hotkey_registered =
            unsafe { RegisterHotKey(ptr::null_mut(), HOTKEY_ID, MOD_CONTROL | MOD_ALT, VK_P) } != 0;
    }

    let mut telemetry = TelemetryHandle::start(config.clone(), history, None);
    let mut auto_state = AutoOptimizerState::default();
    let mut last_eval = Instant::now();
    let mut last_tick_update = Instant::now() - Duration::from_secs(2);
    let mut last_alert_beep = Instant::now() - Duration::from_secs(300);

    win_util::trim_working_set();

    let timer_id = unsafe { SetTimer(ptr::null_mut(), TIMER_ID, 150, 0) };
    let mut msg = Msg {
        hwnd: ptr::null_mut(),
        message: 0,
        w_param: 0,
        l_param: 0,
        time: 0,
        pt: Point { x: 0, y: 0 },
    };

    loop {
        let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if ret <= 0 || msg.message == WM_QUIT {
            break;
        }

        // Global Ctrl+Alt+P hotkey cycles Eco -> Balanced -> Performance
        if msg.message == WM_HOTKEY && msg.w_param as i32 == HOTKEY_ID {
            let next = match config.active_mode {
                OptimizationMode::Eco => OptimizationMode::Balanced,
                OptimizationMode::Balanced => OptimizationMode::Performance,
                OptimizationMode::Performance | OptimizationMode::Custom => OptimizationMode::Eco,
            };
            auto_state.on_manual_mode_change();
            apply_mode(
                &mut config,
                &mut plans,
                &telemetry,
                &tray,
                next,
                None,
                detected_max_hz,
            );
            continue;
        }

        if msg.message == WM_TIMER {
            // 1. Handle IPC commands from the on-demand egui UI
            if let Some(cmd) = take_command() {
                match cmd {
                    DaemonCommand::ReloadConfig => {
                        let mut fresh = AppConfig::load();
                        fresh.start_with_windows =
                            startup::is_enabled() || startup::is_elevated_task_installed();
                        // Sync global hotkey registration if toggled
                        if fresh.auto_opt.hotkey_enabled && !hotkey_registered {
                            hotkey_registered = unsafe {
                                RegisterHotKey(
                                    ptr::null_mut(),
                                    HOTKEY_ID,
                                    MOD_CONTROL | MOD_ALT,
                                    VK_P,
                                )
                            } != 0;
                        } else if !fresh.auto_opt.hotkey_enabled && hotkey_registered {
                            unsafe {
                                let _ = UnregisterHotKey(ptr::null_mut(), HOTKEY_ID);
                            }
                            hotkey_registered = false;
                        }
                        config = fresh;
                        if let Ok(mut s) = telemetry.shared.lock() {
                            s.config = config.clone();
                        }
                        tray.sync_menu(
                            config.active_mode,
                            config.auto_opt.enabled,
                            config.start_with_windows,
                        );
                    }
                    DaemonCommand::SetMode { mode } => {
                        auto_state.on_manual_mode_change();
                        apply_mode(
                            &mut config,
                            &mut plans,
                            &telemetry,
                            &tray,
                            mode,
                            None,
                            detected_max_hz,
                        );
                    }
                    DaemonCommand::Quit => {
                        break;
                    }
                }
            }

            // 2. Drain tray click/menu actions
            let mut quit_now = false;
            while let Some(action) = tray.poll_action() {
                match action {
                    TrayAction::ShowWindow => spawn_ui_window(),
                    TrayAction::HideWindow => {
                        let h = win_util::find_app_window();
                        if h != 0 {
                            win_util::hide_to_tray(h);
                        }
                    }
                    TrayAction::SetMode(m) => {
                        auto_state.on_manual_mode_change();
                        apply_mode(
                            &mut config,
                            &mut plans,
                            &telemetry,
                            &tray,
                            m,
                            None,
                            detected_max_hz,
                        );
                    }
                    TrayAction::OptimizeRam => {
                        let _ = crate::sys_monitor::optimize_ram();
                        win_util::trim_working_set();
                    }
                    TrayAction::ToggleAutoOpt => {
                        config.auto_opt.enabled = !config.auto_opt.enabled;
                        let _ = config.save();
                        if let Ok(mut s) = telemetry.shared.lock() {
                            s.config = config.clone();
                        }
                        tray.sync_menu(
                            config.active_mode,
                            config.auto_opt.enabled,
                            config.start_with_windows,
                        );
                    }
                    TrayAction::ToggleStartup => {
                        let target = !config.start_with_windows;
                        if startup::set_enabled(target).is_ok() {
                            config.start_with_windows = target;
                            let _ = config.save();
                            if let Ok(mut s) = telemetry.shared.lock() {
                                s.config = config.clone();
                            }
                            tray.sync_menu(
                                config.active_mode,
                                config.auto_opt.enabled,
                                config.start_with_windows,
                            );
                        }
                    }
                    TrayAction::Exit => {
                        quit_now = true;
                        break;
                    }
                }
            }
            if quit_now {
                break;
            }

            // 3. Telemetry update once per second
            if last_tick_update.elapsed() < Duration::from_millis(850) {
                continue;
            }
            last_tick_update = Instant::now();

            let (snap, today_cost) = if let Ok(s) = telemetry.shared.lock() {
                (s.snapshot.clone(), s.history.today().cost)
            } else {
                continue;
            };

            let now = Instant::now();
            let dt = now.duration_since(last_eval).as_secs_f64();
            if dt >= 1.0 {
                last_eval = now;
                if let Some((new_mode, reason)) = auto_state.evaluate(
                    dt,
                    &config,
                    snap.cpu_usage_pct,
                    snap.gpu.util_pct,
                    if snap.gpu.available { snap.gpu.power_w } else { 0.0 },
                    snap.is_peak_tariff,
                ) {
                    log_auto_switch(config.active_mode, new_mode, &reason);
                    apply_mode(
                        &mut config,
                        &mut plans,
                        &telemetry,
                        &tray,
                        new_mode,
                        auto_state.detected_game.as_deref(),
                        detected_max_hz,
                    );
                }
                write_live_snapshot(&snap);
            }

            // Thermal & tiered slab warning alerts (gentle, rate-limited to once every 5 min)
            let mut alert_suffix = String::new();
            let gpu_hot = config.auto_opt.gpu_temp_alert_c > 0.0
                && snap.gpu.available
                && snap.gpu.temp_c >= config.auto_opt.gpu_temp_alert_c;
            if gpu_hot {
                alert_suffix.push_str(&format!(" | HOT {:.0}°C", snap.gpu.temp_c));
            }
            if config.tariff.mode == RateMode::TieredSlabs {
                if let Some((limit, rem, _)) = config
                    .tariff
                    .tiered
                    .next_slab_warning(config.tariff.tiered.household_monthly_kwh)
                {
                    alert_suffix.push_str(&format!(" | {rem:.0}u to {limit:.0}u slab"));
                }
            }
            if gpu_hot && last_alert_beep.elapsed() >= Duration::from_secs(300) {
                last_alert_beep = Instant::now();
                unsafe {
                    let _ = MessageBeep(MB_ICONWARNING);
                }
            }

            let cph = config.tariff.format_money(snap.cost_per_hour);
            let td = config.tariff.format_money_2dp(today_cost);
            tray.update_live(
                snap.wall_watts,
                &format!("{cph}{alert_suffix}"),
                &td,
                config.active_mode,
                config.tray_icon_style,
            );

            if dt >= 1.0 && snap.session_seconds as u64 % 30 == 0 {
                win_util::trim_working_set();
            }
        } else {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    if hotkey_registered {
        unsafe {
            let _ = UnregisterHotKey(ptr::null_mut(), HOTKEY_ID);
        }
    }
    if timer_id != 0 {
        unsafe {
            let _ = KillTimer(ptr::null_mut(), timer_id);
        }
    }
    telemetry.stop();
    let _ = config.save();
}

fn log_auto_switch(from: OptimizationMode, to: OptimizationMode, reason: &str) {
    use std::io::Write;
    let dir = crate::config::app_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("auto_switch.log");
    // Rotate if over ~64 KB
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 65_536 {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] {} -> {} ({reason})", from.label(), to.label());
    }
}

fn apply_mode(
    config: &mut AppConfig,
    plans: &mut Vec<crate::optimizer::PowerPlan>,
    telemetry: &TelemetryHandle,
    tray: &TrayHandle,
    mode: OptimizationMode,
    active_game: Option<&str>,
    detected_max_hz: u32,
) {
    config.active_mode = mode;
    let mut profile = config.profiles.get(mode).clone();
    let mut custom_gpu_override: Option<u32> = None;

    // When entering Performance/Gaming mode, honor per-game override first, else default gaming plan
    if mode == OptimizationMode::Performance {
        let mut matched_game = false;
        if let Some(game_exe) = active_game {
            let lower = game_exe.to_lowercase();
            if let Some(gp) = config
                .auto_opt
                .game_profiles
                .iter()
                .find(|g| lower.contains(&g.exe_name.trim().to_lowercase()) && !g.exe_name.trim().is_empty())
            {
                if plans.iter().any(|p| p.guid.eq_ignore_ascii_case(&gp.plan_guid)) {
                    profile.preferred_plan_guid = gp.plan_guid.clone();
                }
                if gp.gpu_limit_w > 0 {
                    custom_gpu_override = Some(gp.gpu_limit_w);
                }
                matched_game = true;
            }
        }
        if !matched_game
            && !config.auto_opt.gaming_plan_guid.is_empty()
            && plans
                .iter()
                .any(|p| p.guid.eq_ignore_ascii_case(&config.auto_opt.gaming_plan_guid))
        {
            profile.preferred_plan_guid = config.auto_opt.gaming_plan_guid.clone();
        }
    }

    if let Ok((_msg, gpu_target)) = apply_profile(mode, &profile, plans) {
        *plans = list_power_plans();
        if config.auto_opt.apply_gpu_limit {
            if let Some(lim) = custom_gpu_override.or(gpu_target) {
                if let Ok(mut s) = telemetry.shared.lock() {
                    s.pending_gpu_limit = Some(lim);
                } else {
                    let _ = gpu_nvml::set_gpu_power_limit_cli(lim);
                }
            }
        }
    }

    // Optional automatic monitor refresh rate switch (60 Hz in Eco <-> Max Hz in Balanced/Gaming)
    if config.auto_opt.switch_refresh_rate {
        let target_hz = match mode {
            OptimizationMode::Eco => config.auto_opt.eco_refresh_hz.max(30),
            OptimizationMode::Balanced | OptimizationMode::Performance | OptimizationMode::Custom => {
                if config.auto_opt.active_refresh_hz >= 30 {
                    config.auto_opt.active_refresh_hz
                } else {
                    detected_max_hz
                }
            }
        };
        let _ = display::set_refresh_hz(target_hz);
    }

    let _ = config.save();
    if let Ok(mut s) = telemetry.shared.lock() {
        s.config = config.clone();
    }
    tray.sync_menu(config.active_mode, config.auto_opt.enabled, config.start_with_windows);
}
