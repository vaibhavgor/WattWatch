#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod daemon;
mod display;
mod history;
mod ipc;
mod optimizer;
mod sensors;
mod startup;
mod sys_monitor;
mod tray;
mod win_util;

use app::WattWatchApp;
use eframe::egui;
use std::ffi::c_void;
use std::ptr;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn GetLastError() -> u32;
}

const ERROR_ALREADY_EXISTS: u32 = 183;

fn acquire_mutex(name: &str) -> bool {
    let wname: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let handle = CreateMutexW(ptr::null(), 1, wname.as_ptr());
        if handle.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return false;
        }
        true
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let is_ui = args.iter().any(|a| a == "--ui");
    let start_in_tray = args.iter().any(|a| a == "--tray" || a == "--minimized");

    if is_ui {
        // On-demand egui dashboard process: exits completely when closed to free all OpenGL RAM
        if !acquire_mutex("Local\\WattWatch_UI_Mutex") {
            let hwnd = win_util::find_app_window();
            win_util::show_and_focus(hwnd);
            return Ok(());
        }
        let cfg = config::AppConfig::load();
        let win_size = [490.0_f32, 640.0_f32];
        let mut viewport = egui::ViewportBuilder::default()
            .with_title(win_util::WINDOW_TITLE)
            .with_inner_size(win_size)
            .with_min_inner_size([430.0, 480.0])
            .with_resizable(true);
        if cfg.anchor_to_tray {
            if let Some(pos) = win_util::tray_popup_position(win_size[0], win_size[1]) {
                viewport = viewport.with_position(pos);
            }
        }
        let options = eframe::NativeOptions {
            viewport,
            ..Default::default()
        };
        return eframe::run_native(
            "WattWatch",
            options,
            Box::new(move |cc| Ok(Box::new(WattWatchApp::new(cc)))),
        );
    }

    // Default / --tray: run the ultra-low-RAM native Win32 daemon (no OpenGL / eframe / accesskit!)
    if !acquire_mutex("Local\\WattWatch_Daemon_Mutex") {
        // If user launched WattWatch manually again, open the dashboard window!
        if !start_in_tray {
            daemon::spawn_ui_window();
        }
        return Ok(());
    }

    // If user launched manually (not --tray startup), also show the dashboard window
    if !start_in_tray {
        daemon::spawn_ui_window();
    }

    daemon::run_daemon();
    Ok(())
}
