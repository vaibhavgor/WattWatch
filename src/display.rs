//! Pure Win32 display refresh-rate switcher (`EnumDisplaySettingsW` / `ChangeDisplaySettingsExW`).
//! Lets WattWatch drop to 60 Hz in Eco mode and snap back to max Hz in Balanced/Gaming.

use std::ptr;

const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;
const CDS_TEST: u32 = 0x0000_0002;
const DISP_CHANGE_SUCCESSFUL: i32 = 0;

#[repr(C)]
#[derive(Clone)]
struct DevModeW {
    dm_device_name: [u16; 32],
    dm_spec_version: u16,
    dm_driver_version: u16,
    dm_size: u16,
    dm_driver_extra: u16,
    dm_fields: u32,
    union_bytes: [u8; 16],
    dm_color: i16,
    dm_duplex: i16,
    dm_y_resolution: i16,
    dm_tt_option: i16,
    dm_collate: i16,
    dm_form_name: [u16; 32],
    dm_log_pixels: u16,
    dm_bits_per_pel: u32,
    dm_pels_width: u32,
    dm_pels_height: u32,
    dm_display_flags: u32,
    dm_display_frequency: u32,
    dm_icm_method: u32,
    dm_icm_intent: u32,
    dm_media_type: u32,
    dm_dither_type: u32,
    dm_reserved1: u32,
    dm_reserved2: u32,
    dm_panning_width: u32,
    dm_panning_height: u32,
}

impl DevModeW {
    fn new() -> Self {
        let mut dm: Self = unsafe { std::mem::zeroed() };
        dm.dm_size = std::mem::size_of::<Self>() as u16;
        dm
    }
}

#[link(name = "user32")]
extern "system" {
    fn EnumDisplaySettingsW(
        lpsz_device_name: *const u16,
        i_mode_num: u32,
        lp_dev_mode: *mut DevModeW,
    ) -> i32;
    fn ChangeDisplaySettingsExW(
        lpsz_device_name: *const u16,
        lp_dev_mode: *mut DevModeW,
        hwnd: *mut std::ffi::c_void,
        dw_flags: u32,
        l_param: *mut std::ffi::c_void,
    ) -> i32;
}

pub fn current_refresh_hz() -> Option<u32> {
    let mut dm = DevModeW::new();
    let ok = unsafe { EnumDisplaySettingsW(ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) };
    if ok != 0 && dm.dm_display_frequency > 0 {
        Some(dm.dm_display_frequency)
    } else {
        None
    }
}

/// Lists distinct supported refresh rates for the current resolution (sorted ascending).
pub fn supported_refresh_rates() -> Vec<u32> {
    let mut cur = DevModeW::new();
    if unsafe { EnumDisplaySettingsW(ptr::null(), ENUM_CURRENT_SETTINGS, &mut cur) } == 0 {
        return Vec::new();
    }
    let (w, h, bpp) = (cur.dm_pels_width, cur.dm_pels_height, cur.dm_bits_per_pel);

    let mut rates = Vec::new();
    let mut mode_idx = 0u32;
    loop {
        let mut dm = DevModeW::new();
        let ok = unsafe { EnumDisplaySettingsW(ptr::null(), mode_idx, &mut dm) };
        if ok == 0 {
            break;
        }
        mode_idx += 1;
        if dm.dm_pels_width == w
            && dm.dm_pels_height == h
            && dm.dm_bits_per_pel == bpp
            && dm.dm_display_frequency >= 30
            && !rates.contains(&dm.dm_display_frequency)
        {
            rates.push(dm.dm_display_frequency);
        }
    }
    rates.sort_unstable();
    rates
}

pub fn set_refresh_hz(target_hz: u32) -> Result<String, String> {
    let mut dm = DevModeW::new();
    if unsafe { EnumDisplaySettingsW(ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) } == 0 {
        return Err("Unable to query current display settings".to_string());
    }
    if dm.dm_display_frequency == target_hz {
        return Ok(format!("Display already at {target_hz} Hz"));
    }

    let rates = supported_refresh_rates();
    if rates.is_empty() {
        return Err("No refresh rates reported by monitor".to_string());
    }
    // Choose closest supported rate
    let chosen = rates
        .into_iter()
        .min_by_key(|&r| (r as i64 - target_hz as i64).abs())
        .unwrap_or(target_hz);
    if dm.dm_display_frequency == chosen {
        return Ok(format!("Display already at {chosen} Hz"));
    }

    dm.dm_display_frequency = chosen;
    dm.dm_fields = DM_DISPLAYFREQUENCY;

    let test = unsafe { ChangeDisplaySettingsExW(ptr::null(), &mut dm, ptr::null_mut(), CDS_TEST, ptr::null_mut()) };
    if test != DISP_CHANGE_SUCCESSFUL {
        return Err(format!("Display rejected {chosen} Hz (code {test})"));
    }
    let apply = unsafe { ChangeDisplaySettingsExW(ptr::null(), &mut dm, ptr::null_mut(), 0, ptr::null_mut()) };
    if apply == DISP_CHANGE_SUCCESSFUL {
        Ok(format!("Monitor refresh rate set to {chosen} Hz"))
    } else {
        Err(format!("Failed to switch to {chosen} Hz (code {apply})"))
    }
}
