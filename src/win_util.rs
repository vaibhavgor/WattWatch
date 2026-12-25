//! Pure Win32 helpers for reliable taskbar/tray show/hide/restore and memory trimming.

use std::ffi::c_void;
use std::ptr;

pub const WINDOW_TITLE: &str = "WattWatch — Power & Cost Monitor";

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;
const SPI_GETWORKAREA: u32 = 0x0030;

#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
    fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
    fn IsIconic(h_wnd: *mut c_void) -> i32;
    fn SetForegroundWindow(h_wnd: *mut c_void) -> i32;
    fn BringWindowToTop(h_wnd: *mut c_void) -> i32;
    fn SetWindowPos(
        h_wnd: *mut c_void,
        h_wnd_insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut c_void,
        f_win_ini: u32,
    ) -> i32;
}

/// Computes a clean tray-flyout top-left position anchored near the bottom-right taskbar corner.
pub fn tray_popup_position(win_w: f32, win_h: f32) -> Option<[f32; 2]> {
    let mut rc = WinRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rc as *mut WinRect as *mut c_void,
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let margin = 10.0;
    let x = (rc.right as f32 - win_w - margin).max(rc.left as f32 + margin);
    let y = (rc.bottom as f32 - win_h - margin).max(rc.top as f32 + margin);
    Some([x, y])
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn SetProcessWorkingSetSize(
        h_process: *mut c_void,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
    ) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn find_app_window() -> isize {
    let title = to_wide(WINDOW_TITLE);
    unsafe { FindWindowW(ptr::null(), title.as_ptr()) as isize }
}

pub fn show_and_focus(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = hwnd as *mut c_void;
        let _ = ShowWindow(h, SW_SHOW);
        if IsIconic(h) != 0 {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetWindowPos(h, ptr::null_mut(), 0, 0, 0, 0, 0x0043);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
    }
}

pub fn hide_to_tray(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd as *mut c_void, SW_HIDE);
    }
}

/// Asks Windows to page out cold initialization pages when WattWatch sits hidden in the tray.
pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
