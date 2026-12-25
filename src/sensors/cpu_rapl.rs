//! Pure Win32 PDH reader for Windows 10/11 RAPL Energy Meter counters.
//! Zero kernel drivers, zero admin rights, zero subprocess spawning.

use std::ffi::c_void;
use std::ptr;

type PdhStatus = i32;
type PdhHQuery = *mut c_void;
type PdhHCounter = *mut c_void;

const ERROR_SUCCESS: PdhStatus = 0;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_FMT_DOUBLE: u32 = 0x0000_0200;

#[repr(C)]
struct PdhFmtCounterValueDouble {
    c_status: u32,
    double_value: f64,
}

#[link(name = "pdh")]
extern "system" {
    fn PdhOpenQueryW(
        sz_data_source: *const u16,
        dw_user_data: usize,
        ph_query: *mut PdhHQuery,
    ) -> PdhStatus;

    fn PdhAddEnglishCounterW(
        h_query: PdhHQuery,
        sz_full_counter_path: *const u16,
        dw_user_data: usize,
        ph_counter: *mut PdhHCounter,
    ) -> PdhStatus;

    fn PdhExpandWildCardPathW(
        sz_data_source: *const u16,
        sz_wild_card_path: *const u16,
        msz_expanded_path_list: *mut u16,
        pcch_path_list_length: *mut u32,
        dw_flags: u32,
    ) -> PdhStatus;

    fn PdhCollectQueryData(h_query: PdhHQuery) -> PdhStatus;

    fn PdhGetFormattedCounterValue(
        h_counter: PdhHCounter,
        dw_format: u32,
        lpdw_type: *mut u32,
        p_value: *mut PdhFmtCounterValueDouble,
    ) -> PdhStatus;

    fn PdhCloseQuery(h_query: PdhHQuery) -> PdhStatus;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn expand_wildcard_paths(pattern: &str) -> Vec<String> {
    let wide_pattern = to_wide(pattern);
    let mut buf_len: u32 = 0;

    unsafe {
        let status = PdhExpandWildCardPathW(
            ptr::null(),
            wide_pattern.as_ptr(),
            ptr::null_mut(),
            &mut buf_len,
            0,
        );
        if status as u32 != PDH_MORE_DATA && status != ERROR_SUCCESS {
            return Vec::new();
        }
        if buf_len == 0 {
            return Vec::new();
        }

        let mut buf: Vec<u16> = vec![0; buf_len as usize];
        let status2 = PdhExpandWildCardPathW(
            ptr::null(),
            wide_pattern.as_ptr(),
            buf.as_mut_ptr(),
            &mut buf_len,
            0,
        );
        if status2 != ERROR_SUCCESS {
            return Vec::new();
        }

        let mut results = Vec::new();
        let mut start = 0;
        for i in 0..buf.len() {
            if buf[i] == 0 {
                if i > start {
                    if let Ok(s) = String::from_utf16(&buf[start..i]) {
                        results.push(s);
                    }
                }
                start = i + 1;
                if i + 1 < buf.len() && buf[i + 1] == 0 {
                    break;
                }
            }
        }
        results
    }
}

#[derive(Debug, Clone)]
pub struct CpuPowerSample {
    pub package_watts: Option<f64>,
    pub core_watts: Vec<(String, f64)>,
}

struct CounterEntry {
    label: String,
    is_package: bool,
    handle: PdhHCounter,
}

pub struct RaplReader {
    query: PdhHQuery,
    counters: Vec<CounterEntry>,
    primed: bool,
}

// Safety: RaplReader is owned exclusively by the telemetry worker thread.
unsafe impl Send for RaplReader {}

impl RaplReader {
    pub fn new() -> Option<Self> {
        let paths = expand_wildcard_paths("\\Energy Meter(*)\\Power");
        if paths.is_empty() {
            return None;
        }

        let mut query: PdhHQuery = ptr::null_mut();
        let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
        if status != ERROR_SUCCESS || query.is_null() {
            return None;
        }

        let mut counters = Vec::new();
        for path in paths {
            let lower = path.to_lowercase();
            if lower.contains("(_total)") {
                continue;
            }
            let is_pkg = lower.contains("_pkg)");
            let is_core = lower.contains("_core)");
            if !is_pkg && !is_core {
                continue;
            }

            let wide_path = to_wide(&path);
            let mut handle: PdhHCounter = ptr::null_mut();
            let add_status =
                unsafe { PdhAddEnglishCounterW(query, wide_path.as_ptr(), 0, &mut handle) };
            if add_status == ERROR_SUCCESS && !handle.is_null() {
                let label = extract_label(&path);
                counters.push(CounterEntry {
                    label,
                    is_package: is_pkg,
                    handle,
                });
            }
        }

        if counters.is_empty() {
            unsafe { PdhCloseQuery(query) };
            return None;
        }

        // Prime first query collection
        unsafe {
            let _ = PdhCollectQueryData(query);
        }

        // Keep core entries naturally sorted (Core 0, Core 2, ..., Core 14)
        counters.sort_by_key(|c| {
            if c.is_package {
                (0u8, 0u32)
            } else {
                let num = c
                    .label
                    .trim_start_matches("Core ")
                    .parse::<u32>()
                    .unwrap_or(999);
                (1u8, num)
            }
        });

        Some(Self {
            query,
            counters,
            primed: true,
        })
    }

    pub fn is_available(&self) -> bool {
        self.primed && !self.counters.is_empty()
    }

    pub fn sample(&mut self) -> CpuPowerSample {
        let mut pkg_total = 0.0;
        let mut has_pkg = false;
        let mut core_watts = Vec::new();

        let status = unsafe { PdhCollectQueryData(self.query) };
        if status != ERROR_SUCCESS {
            return CpuPowerSample {
                package_watts: None,
                core_watts,
            };
        }

        for entry in &self.counters {
            let mut val = PdhFmtCounterValueDouble {
                c_status: 0,
                double_value: 0.0,
            };
            let mut ctype: u32 = 0;
            let res = unsafe {
                PdhGetFormattedCounterValue(entry.handle, PDH_FMT_DOUBLE, &mut ctype, &mut val)
            };
            if res == ERROR_SUCCESS && val.double_value.is_finite() && val.double_value >= 0.0 {
                // Windows Energy Meter reports power in milliwatts (mW)
                let watts = val.double_value / 1000.0;
                // Sanity clamp against transient wraparound spikes
                if watts < 600.0 {
                    if entry.is_package {
                        pkg_total += watts;
                        has_pkg = true;
                    } else {
                        core_watts.push((entry.label.clone(), watts));
                    }
                }
            }
        }

        let package_watts = if has_pkg {
            Some(pkg_total)
        } else if !core_watts.is_empty() {
            Some(core_watts.iter().map(|(_, w)| *w).sum())
        } else {
            None
        };

        CpuPowerSample {
            package_watts,
            core_watts,
        }
    }
}

impl Drop for RaplReader {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
            self.query = ptr::null_mut();
        }
    }
}

fn extract_label(path: &str) -> String {
    let lower = path.to_lowercase();
    if let (Some(start), Some(end)) = (lower.find('('), lower.find(')')) {
        let inside = &lower[start + 1..end];
        if inside.contains("_pkg") {
            return "Package".to_string();
        }
        if let Some(pos) = inside.find("_core") {
            let rest = &inside[pos + 5..];
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !num.is_empty() {
                return format!("Core {num}");
            }
        }
        return inside.to_string();
    }
    path.to_string()
}
