//! Windows per-user auto-start helper via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! Uses `advapi32.dll` directly — no admin rights and no subprocess spawning.

use std::ffi::c_void;
use std::ptr;

type HKey = *mut c_void;
type LStatus = i32;

const HKEY_CURRENT_USER: HKey = 0x8000_0001u32 as usize as HKey;
const KEY_READ: u32 = 0x20019;
const KEY_WRITE: u32 = 0x20006;
const REG_SZ: u32 = 1;
const ERROR_SUCCESS: LStatus = 0;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "WattWatch";

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        h_key: HKey,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut HKey,
    ) -> LStatus;

    fn RegQueryValueExW(
        h_key: HKey,
        lp_value_name: *const u16,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> LStatus;

    fn RegSetValueExW(
        h_key: HKey,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> LStatus;

    fn RegDeleteValueW(h_key: HKey, lp_value_name: *const u16) -> LStatus;
    fn RegCloseKey(h_key: HKey) -> LStatus;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_enabled() -> bool {
    let subkey = to_wide(RUN_SUBKEY);
    let val_name = to_wide(VALUE_NAME);
    let mut hkey: HKey = ptr::null_mut();

    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS
        {
            return false;
        }
        let mut reg_type: u32 = 0;
        let mut data_len: u32 = 0;
        let res = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            &mut reg_type,
            ptr::null_mut(),
            &mut data_len,
        );
        let _ = RegCloseKey(hkey);
        res == ERROR_SUCCESS && data_len > 0
    }
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    let subkey = to_wide(RUN_SUBKEY);
    let val_name = to_wide(VALUE_NAME);
    let mut hkey: HKey = ptr::null_mut();

    unsafe {
        let open_res = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if open_res != ERROR_SUCCESS {
            return Err(format!("Failed to open Run registry key (code {open_res})"));
        }

        let res = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| {
                    let _ = RegCloseKey(hkey);
                    format!("Failed to locate executable: {e}")
                })?;
            let cmd = format!("\"{}\" --tray", exe.display());
            let wide_cmd = to_wide(&cmd);
            let byte_len = (wide_cmd.len() * std::mem::size_of::<u16>()) as u32;
            let st = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wide_cmd.as_ptr() as *const u8,
                byte_len,
            );
            if st == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(format!("Failed to write startup entry (code {st})"))
            }
        } else {
            let st = RegDeleteValueW(hkey, val_name.as_ptr());
            // ERROR_FILE_NOT_FOUND (2) is fine when disabling
            if st == ERROR_SUCCESS || st == 2 {
                Ok(())
            } else {
                Err(format!("Failed to remove startup entry (code {st})"))
            }
        };

        let _ = RegCloseKey(hkey);
        res
    }
}

/// Checks whether the elevated Task Scheduler entry (`WattWatchElevated`) exists.
pub fn is_elevated_task_installed() -> bool {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("schtasks")
        .args(["/Query", "/TN", "WattWatchElevated"])
        .creation_flags(0x0800_0000)
        .output();
    matches!(out, Ok(o) if o.status.success())
}

/// Creates or removes a Windows Task Scheduler job with `HIGHEST` privileges so WattWatch
/// starts silently with zero UAC prompt and can change RTX 3060 GPU wattage limits automatically.
pub fn set_elevated_task(enable: bool) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    if enable {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Failed to locate executable: {e}"))?;
        let tr = format!("\"{}\" --tray", exe.display());
        let out = std::process::Command::new("schtasks")
            .args([
                "/Create",
                "/TN",
                "WattWatchElevated",
                "/TR",
                &tr,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
            ])
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("Failed to run schtasks: {e}"))?;
        if out.status.success() {
            // Avoid double-launching via HKCU Run when elevated task is active
            let _ = set_enabled(false);
            Ok("Installed silent elevated Task Scheduler autostart (RL HIGHEST)".to_string())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.to_lowercase().contains("access is denied") {
                Err("Run WattWatch as Administrator once to install the elevated startup task".to_string())
            } else {
                Err(if err.is_empty() {
                    "schtasks failed (try running as Administrator once)".to_string()
                } else {
                    err
                })
            }
        }
    } else {
        let out = std::process::Command::new("schtasks")
            .args(["/Delete", "/TN", "WattWatchElevated", "/F"])
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("Failed to run schtasks: {e}"))?;
        if out.status.success() {
            Ok("Removed elevated Task Scheduler entry".to_string())
        } else {
            Ok("No elevated task found".to_string())
        }
    }
}
