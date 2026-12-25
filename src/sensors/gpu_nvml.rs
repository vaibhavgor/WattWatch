//! Dynamic loader for NVIDIA NVML (`nvml.dll`) with zero extra crate dependencies.
//! Falls back gracefully to `nvidia-smi` if `nvml.dll` is unavailable.

use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const NVML_SUCCESS: i32 = 0;
const NVML_TEMPERATURE_GPU: u32 = 0;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnInit = unsafe extern "system" fn() -> i32;
type FnShutdown = unsafe extern "system" fn() -> i32;
type FnGetHandle = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;
type FnGetName = unsafe extern "system" fn(*mut c_void, *mut c_char, u32) -> i32;
type FnGetPowerUsage = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type FnGetEnforcedLimit = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type FnGetLimitConstraints = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32;
type FnSetPowerLimit = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnGetTemp = unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> i32;
type FnGetUtil = unsafe extern "system" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type FnGetMemory = unsafe extern "system" fn(*mut c_void, *mut NvmlMemory) -> i32;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuSample {
    pub available: bool,
    pub source: String,
    pub name: String,
    pub power_w: f64,
    pub power_limit_w: f64,
    pub min_limit_w: f64,
    pub max_limit_w: f64,
    pub temp_c: f32,
    pub util_pct: f32,
    pub vram_used_mb: f64,
    pub vram_total_mb: f64,
}

pub struct NvmlReader {
    lib: *mut c_void,
    device: *mut c_void,
    name: String,
    min_limit_w: f64,
    max_limit_w: f64,
    fn_shutdown: FnShutdown,
    fn_get_power: FnGetPowerUsage,
    fn_get_limit: Option<FnGetEnforcedLimit>,
    fn_get_temp: Option<FnGetTemp>,
    fn_get_util: Option<FnGetUtil>,
    fn_get_mem: Option<FnGetMemory>,
    fn_set_limit: Option<FnSetPowerLimit>,
}

// Safety: Owned exclusively by the telemetry worker thread.
unsafe impl Send for NvmlReader {}

unsafe fn load_sym<T: Copy>(lib: *mut c_void, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let ptr = GetProcAddress(lib, cname.as_ptr());
    if ptr.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&ptr))
    }
}

impl NvmlReader {
    pub fn new() -> Option<Self> {
        unsafe {
            let dll = CString::new("nvml.dll").ok()?;
            let lib = LoadLibraryA(dll.as_ptr());
            if lib.is_null() {
                return None;
            }

            let fn_init: Option<FnInit> =
                load_sym(lib, "nvmlInit_v2").or_else(|| load_sym(lib, "nvmlInit"));
            let Some(fn_init) = fn_init else {
                FreeLibrary(lib);
                return None;
            };
            if fn_init() != NVML_SUCCESS {
                FreeLibrary(lib);
                return None;
            }

            let fn_shutdown: Option<FnShutdown> = load_sym(lib, "nvmlShutdown");
            let fn_get_handle: Option<FnGetHandle> = load_sym(lib, "nvmlDeviceGetHandleByIndex_v2")
                .or_else(|| load_sym(lib, "nvmlDeviceGetHandleByIndex"));
            let fn_get_power: Option<FnGetPowerUsage> = load_sym(lib, "nvmlDeviceGetPowerUsage");

            let (Some(fn_shutdown), Some(fn_get_handle), Some(fn_get_power)) =
                (fn_shutdown, fn_get_handle, fn_get_power)
            else {
                if let Some(sd) = fn_shutdown {
                    let _ = sd();
                }
                FreeLibrary(lib);
                return None;
            };

            let mut device: *mut c_void = ptr::null_mut();
            if fn_get_handle(0, &mut device) != NVML_SUCCESS || device.is_null() {
                let _ = fn_shutdown();
                FreeLibrary(lib);
                return None;
            }

            let mut name = "NVIDIA GPU".to_string();
            if let Some(fn_get_name) = load_sym::<FnGetName>(lib, "nvmlDeviceGetName") {
                let mut buf = [0u8; 96];
                if fn_get_name(device, buf.as_mut_ptr() as *mut c_char, buf.len() as u32)
                    == NVML_SUCCESS
                {
                    if let Ok(s) = CStr::from_ptr(buf.as_ptr() as *const c_char).to_str() {
                        if !s.is_empty() {
                            name = s.to_string();
                        }
                    }
                }
            }

            let mut min_limit_w = 0.0;
            let mut max_limit_w = 0.0;
            if let Some(fn_constraints) =
                load_sym::<FnGetLimitConstraints>(lib, "nvmlDeviceGetPowerManagementLimitConstraints")
            {
                let (mut min_mw, mut max_mw) = (0u32, 0u32);
                if fn_constraints(device, &mut min_mw, &mut max_mw) == NVML_SUCCESS {
                    min_limit_w = min_mw as f64 / 1000.0;
                    max_limit_w = max_mw as f64 / 1000.0;
                }
            }

            Some(Self {
                lib,
                device,
                name,
                min_limit_w,
                max_limit_w,
                fn_shutdown,
                fn_get_power,
                fn_get_limit: load_sym(lib, "nvmlDeviceGetEnforcedPowerLimit")
                    .or_else(|| load_sym(lib, "nvmlDeviceGetPowerManagementLimit")),
                fn_get_temp: load_sym(lib, "nvmlDeviceGetTemperature"),
                fn_get_util: load_sym(lib, "nvmlDeviceGetUtilizationRates"),
                fn_get_mem: load_sym(lib, "nvmlDeviceGetMemoryInfo"),
                fn_set_limit: load_sym(lib, "nvmlDeviceSetPowerManagementLimit"),
            })
        }
    }

    pub fn sample(&self) -> GpuSample {
        let mut s = GpuSample {
            available: true,
            source: "NVML".to_string(),
            name: self.name.clone(),
            min_limit_w: self.min_limit_w,
            max_limit_w: self.max_limit_w,
            ..Default::default()
        };

        unsafe {
            let mut mw: u32 = 0;
            if (self.fn_get_power)(self.device, &mut mw) == NVML_SUCCESS {
                s.power_w = mw as f64 / 1000.0;
            }
            if let Some(f) = self.fn_get_limit {
                let mut lim_mw: u32 = 0;
                if f(self.device, &mut lim_mw) == NVML_SUCCESS {
                    s.power_limit_w = lim_mw as f64 / 1000.0;
                }
            }
            if let Some(f) = self.fn_get_temp {
                let mut t: u32 = 0;
                if f(self.device, NVML_TEMPERATURE_GPU, &mut t) == NVML_SUCCESS {
                    s.temp_c = t as f32;
                }
            }
            if let Some(f) = self.fn_get_util {
                let mut u = NvmlUtilization { gpu: 0, memory: 0 };
                if f(self.device, &mut u) == NVML_SUCCESS {
                    s.util_pct = u.gpu as f32;
                }
            }
            if let Some(f) = self.fn_get_mem {
                let mut m = NvmlMemory {
                    total: 0,
                    free: 0,
                    used: 0,
                };
                if f(self.device, &mut m) == NVML_SUCCESS {
                    s.vram_used_mb = m.used as f64 / (1024.0 * 1024.0);
                    s.vram_total_mb = m.total as f64 / (1024.0 * 1024.0);
                }
            }
        }
        s
    }

    pub fn try_set_limit(&self, watts: u32) -> Result<String, String> {
        let Some(f) = self.fn_set_limit else {
            return Err("NVML power limit API unavailable".to_string());
        };
        let status = unsafe { f(self.device, watts.saturating_mul(1000)) };
        match status {
            NVML_SUCCESS => Ok(format!("GPU power limit set to {watts} W")),
            4 => Err("GPU power limit requires running as Administrator".to_string()),
            other => Err(format!("NVML returned error code {other} (try Administrator)")),
        }
    }
}

impl Drop for NvmlReader {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fn_shutdown)();
            if !self.lib.is_null() {
                FreeLibrary(self.lib);
                self.lib = ptr::null_mut();
            }
        }
    }
}

/// Fallback probe using `nvidia-smi` (hidden console window).
pub fn query_nvidia_smi() -> GpuSample {
    let output = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,power.draw,power.limit,power.min_limit,power.max_limit,temperature.gpu,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(out) = output else {
        return GpuSample::default();
    };
    if !out.status.success() {
        return GpuSample::default();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(line) = text.lines().next() else {
        return GpuSample::default();
    };
    let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if parts.len() < 9 {
        return GpuSample::default();
    }

    GpuSample {
        available: true,
        source: "nvidia-smi".to_string(),
        name: parts[0].to_string(),
        power_w: parts[1].parse().unwrap_or(0.0),
        power_limit_w: parts[2].parse().unwrap_or(0.0),
        min_limit_w: parts[3].parse().unwrap_or(0.0),
        max_limit_w: parts[4].parse().unwrap_or(0.0),
        temp_c: parts[5].parse().unwrap_or(0.0),
        util_pct: parts[6].parse().unwrap_or(0.0),
        vram_used_mb: parts[7].parse().unwrap_or(0.0),
        vram_total_mb: parts[8].parse().unwrap_or(0.0),
    }
}

pub fn set_gpu_power_limit_cli(watts: u32) -> Result<String, String> {
    let output = Command::new("nvidia-smi")
        .args(["-pl", &watts.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to invoke nvidia-smi: {e}"))?;

    if output.status.success() {
        Ok(format!("GPU power limit set to {watts} W"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        if msg.to_lowercase().contains("permission") || msg.to_lowercase().contains("privileg") {
            Err("GPU power limit requires running WattWatch as Administrator".to_string())
        } else if msg.is_empty() {
            Err("nvidia-smi failed (requires Administrator)".to_string())
        } else {
            Err(msg)
        }
    }
}
