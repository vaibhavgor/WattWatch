//! Pure Win32 lazy System Monitor & safe Working-Set RAM Optimizer.
//! Only instantiated when the user opens the "System" tab — zero RAM/CPU overhead otherwise.

use std::ffi::c_void;
use std::ptr;

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const INVALID_HANDLE_VALUE: isize = -1;

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
    fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn SetProcessWorkingSetSize(
        h_process: *mut c_void,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
    ) -> i32;
    fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    fn GetDiskFreeSpaceExW(
        lp_directory_name: *const u16,
        lp_free_bytes_available_to_caller: *mut u64,
        lp_total_number_of_bytes: *mut u64,
        lp_total_number_of_free_bytes: *mut u64,
    ) -> i32;
    fn GetLogicalDrives() -> u32;
}

#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(
        process: *mut c_void,
        ppsmem_counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub name: String,
    pub ram_mb: f64,
    pub threads: u32,
    pub hog_tag: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct DiskInfo {
    pub drive: String,
    pub used_gb: f64,
    pub total_gb: f64,
}

#[derive(Debug, Clone, Default)]
pub struct SysMonitorSnapshot {
    pub ram_used_gb: f64,
    pub ram_avail_gb: f64,
    pub ram_total_gb: f64,
    pub ram_load_pct: u32,
    pub process_count: usize,
    pub top_processes: Vec<ProcEntry>,
    pub disks: Vec<DiskInfo>,
}

pub fn query_ram_status() -> (f64, f64, f64, u32) {
    let mut ms = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return (0.0, 0.0, 0.0, 0);
    }
    let div = 1024.0 * 1024.0 * 1024.0;
    let total = ms.ull_total_phys as f64 / div;
    let avail = ms.ull_avail_phys as f64 / div;
    let used = (ms.ull_total_phys.saturating_sub(ms.ull_avail_phys)) as f64 / div;
    (used, avail, total, ms.dw_memory_load)
}

pub fn sample_system_monitor() -> SysMonitorSnapshot {
    let (ram_used_gb, ram_avail_gb, ram_total_gb, ram_load_pct) = query_ram_status();
    let (procs, process_count) = list_top_processes(18);
    let disks = list_disks();
    SysMonitorSnapshot {
        ram_used_gb,
        ram_avail_gb,
        ram_total_gb,
        ram_load_pct,
        process_count,
        top_processes: procs,
        disks,
    }
}

fn list_top_processes(limit: usize) -> (Vec<ProcEntry>, usize) {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap as isize == INVALID_HANDLE_VALUE {
        return (Vec::new(), 0);
    }

    let mut entry = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; 260],
    };

    let mut list = Vec::new();
    let mut total_count = 0usize;

    unsafe {
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                total_count += 1;
                let pid = entry.th32_process_id;
                if pid > 4 {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !h.is_null() {
                        let mut pmc = ProcessMemoryCounters {
                            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
                            page_fault_count: 0,
                            peak_working_set_size: 0,
                            working_set_size: 0,
                            quota_peak_paged_pool_usage: 0,
                            quota_paged_pool_usage: 0,
                            quota_peak_non_paged_pool_usage: 0,
                            quota_non_paged_pool_usage: 0,
                            pagefile_usage: 0,
                            peak_pagefile_usage: 0,
                        };
                        if GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                            let len = entry
                                .sz_exe_file
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(entry.sz_exe_file.len());
                            let name = String::from_utf16_lossy(&entry.sz_exe_file[..len]);
                            let ram_mb = pmc.working_set_size as f64 / (1024.0 * 1024.0);
                            let hog_tag = classify_power_hog(&name, ram_mb);
                            list.push(ProcEntry {
                                pid,
                                name,
                                ram_mb,
                                threads: entry.cnt_threads,
                                hog_tag,
                            });
                        }
                        let _ = CloseHandle(h);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    list.sort_by(|a, b| b.ram_mb.partial_cmp(&a.ram_mb).unwrap_or(std::cmp::Ordering::Equal));
    list.truncate(limit);
    (list, total_count)
}

fn list_disks() -> Vec<DiskInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    let div = 1024.0 * 1024.0 * 1024.0;

    for i in 0..26u8 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        if ok != 0 && total > 0 {
            let total_gb = total as f64 / div;
            let used_gb = total.saturating_sub(free) as f64 / div;
            out.push(DiskInfo {
                drive: format!("{letter}:"),
                used_gb,
                total_gb,
            });
        }
    }
    out
}

/// Safely trims unused working-set pages for all accessible user processes.
/// Returns `(trimmed_process_count, freed_mb)`.
pub fn optimize_ram() -> (usize, f64) {
    let (used_before_gb, _, _, _) = query_ram_status();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap as isize == INVALID_HANDLE_VALUE {
        return (0, 0.0);
    }

    let mut entry = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; 260],
    };

    let mut trimmed = 0usize;
    unsafe {
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32_process_id;
                if pid > 4 {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
                    if !h.is_null() {
                        if SetProcessWorkingSetSize(h, usize::MAX, usize::MAX) != 0 {
                            trimmed += 1;
                        }
                        let _ = CloseHandle(h);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    let (used_after_gb, _, _, _) = query_ram_status();
    let freed_mb = ((used_before_gb - used_after_gb).max(0.0)) * 1024.0;
    (trimmed, freed_mb)
}

/// Safely trims working-set pages for a single process by PID.
pub fn trim_single_process(pid: u32) -> bool {
    if pid <= 4 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = SetProcessWorkingSetSize(h, usize::MAX, usize::MAX) != 0;
        let _ = CloseHandle(h);
        ok
    }
}

fn classify_power_hog(name: &str, ram_mb: f64) -> Option<&'static str> {
    let lower = name.to_lowercase();
    let known_bg_hogs = [
        "wallpaper32.exe",
        "wallpaper64.exe",
        "icue.exe",
        "armourycrate",
        "gcc.exe",
        "razer",
        "rgb",
        "overwolf",
        "lively.exe",
        "steelseries",
    ];
    if known_bg_hogs.iter().any(|k| lower.contains(k)) {
        return Some("BG HOG");
    }
    if ram_mb >= 900.0 {
        return Some("HIGH RAM");
    }
    None
}

/// Suppress unused-import warnings when only part of `win_util` or `ptr` is referenced.
#[allow(dead_code)]
fn _keep_ptr() {
    let _: *const c_void = ptr::null();
}
