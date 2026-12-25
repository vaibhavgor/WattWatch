pub mod cpu_rapl;
pub mod gpu_nvml;

use crate::config::AppConfig;
use crate::history::EnergyHistory;
use crate::sensors::cpu_rapl::RaplReader;
use crate::sensors::gpu_nvml::{query_nvidia_smi, GpuSample, NvmlReader};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn as_u64(self) -> u64 {
        ((self.high as u64) << 32) | (self.low as u64)
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemTimes(
        lp_idle_time: *mut FileTime,
        lp_kernel_time: *mut FileTime,
        lp_user_time: *mut FileTime,
    ) -> i32;
}

struct CpuUsageSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
}

impl CpuUsageSampler {
    fn new() -> Self {
        let (idle, kernel, user) = read_sys_times();
        Self {
            prev_idle: idle,
            prev_kernel: kernel,
            prev_user: user,
        }
    }

    fn sample_pct(&mut self) -> f32 {
        let (idle, kernel, user) = read_sys_times();
        let d_idle = idle.saturating_sub(self.prev_idle);
        let d_kernel = kernel.saturating_sub(self.prev_kernel);
        let d_user = user.saturating_sub(self.prev_user);
        self.prev_idle = idle;
        self.prev_kernel = kernel;
        self.prev_user = user;
        let total = d_kernel.saturating_add(d_user);
        if total == 0 {
            return 0.0;
        }
        let busy = total.saturating_sub(d_idle);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

fn read_sys_times() -> (u64, u64, u64) {
    let mut idle = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        (0, 0, 0)
    } else {
        (idle.as_u64(), kernel.as_u64(), user.as_u64())
    }
}

pub const HISTORY_RING_LEN: usize = 300; // 5 minutes at 1 Hz

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerSnapshot {
    pub cpu_name: String,
    pub cpu_source: String,
    pub cpu_watts: f64,
    pub cpu_usage_pct: f32,
    pub cpu_core_watts: Vec<(String, f64)>,
    pub gpu: GpuSample,
    pub base_overhead_w: f64,
    pub dc_total_w: f64,
    pub psu_loss_w: f64,
    pub wall_watts: f64,
    pub current_rate: f64,
    pub is_peak_tariff: bool,
    pub cost_per_hour: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub session_seconds: f64,
    pub session_kwh: f64,
    pub session_cost: f64,
    pub wall_history: VecDeque<f32>,
    pub cpu_history: VecDeque<f32>,
    pub gpu_history: VecDeque<f32>,
}

impl Default for PowerSnapshot {
    fn default() -> Self {
        Self {
            cpu_name: "Detecting CPU...".to_string(),
            cpu_source: "...".to_string(),
            cpu_watts: 0.0,
            cpu_usage_pct: 0.0,
            cpu_core_watts: Vec::new(),
            gpu: GpuSample::default(),
            base_overhead_w: 35.0,
            dc_total_w: 35.0,
            psu_loss_w: 3.9,
            wall_watts: 38.9,
            current_rate: 8.0,
            is_peak_tariff: false,
            cost_per_hour: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            session_seconds: 0.0,
            session_kwh: 0.0,
            session_cost: 0.0,
            wall_history: VecDeque::with_capacity(HISTORY_RING_LEN),
            cpu_history: VecDeque::with_capacity(HISTORY_RING_LEN),
            gpu_history: VecDeque::with_capacity(HISTORY_RING_LEN),
        }
    }
}

pub struct SharedState {
    pub snapshot: PowerSnapshot,
    pub history: EnergyHistory,
    pub config: AppConfig,
    pub pending_gpu_limit: Option<u32>,
    pub gpu_limit_result: Option<Result<String, String>>,
    pub shutdown: bool,
}

pub struct TelemetryHandle {
    pub shared: Arc<Mutex<SharedState>>,
    join: Option<thread::JoinHandle<()>>,
}

impl TelemetryHandle {
    pub fn start(
        config: AppConfig,
        history: EnergyHistory,
        egui_ctx: Option<egui::Context>,
    ) -> Self {
        let shared = Arc::new(Mutex::new(SharedState {
            snapshot: PowerSnapshot::default(),
            history,
            config,
            pending_gpu_limit: None,
            gpu_limit_result: None,
            shutdown: false,
        }));

        let shared_bg = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("wattwatch-telemetry".to_string())
            .spawn(move || telemetry_loop(shared_bg, egui_ctx))
            .ok();

        Self { shared, join }
    }

    pub fn stop(&mut self) {
        if let Ok(mut s) = self.shared.lock() {
            s.shutdown = true;
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(s) = self.shared.lock() {
            let _ = s.history.save();
        }
    }
}

fn telemetry_loop(shared: Arc<Mutex<SharedState>>, egui_ctx: Option<egui::Context>) {
    let mut cpu_sampler = CpuUsageSampler::new();
    let cpu_name = "AMD Ryzen / x64 CPU".to_string();

    let mut rapl = RaplReader::new();
    let nvml = NvmlReader::new();
    let mut last_tick = Instant::now();
    let mut last_save = Instant::now();
    let mut first_sample = true;

    loop {
        let (poll_ms, shutdown, pending_limit) = {
            let Ok(mut s) = shared.lock() else {
                break;
            };
            (
                s.config.poll_interval_ms.clamp(250, 5000),
                s.shutdown,
                s.pending_gpu_limit.take(),
            )
        };
        if shutdown {
            break;
        }

        if let Some(limit_w) = pending_limit {
            let res = if let Some(ref reader) = nvml {
                reader.try_set_limit(limit_w)
            } else {
                gpu_nvml::set_gpu_power_limit_cli(limit_w)
            };
            if let Ok(mut s) = shared.lock() {
                s.gpu_limit_result = Some(res);
            }
        }

        thread::sleep(Duration::from_millis(poll_ms));

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f64();
        last_tick = now;

        let cpu_usage = cpu_sampler.sample_pct();
        let (ram_used_gb, _avail, ram_total_gb, _load) = crate::sys_monitor::query_ram_status();

        let rapl_sample = rapl.as_mut().filter(|r| r.is_available()).map(|r| r.sample());
        let gpu = if let Some(ref reader) = nvml {
            reader.sample()
        } else {
            query_nvidia_smi()
        };

        let Ok(mut s) = shared.lock() else {
            break;
        };
        if s.shutdown {
            break;
        }

        let (cpu_watts, cpu_source, cpu_core_watts) = match rapl_sample {
            Some(rs) => {
                if let Some(pkg) = rs.package_watts {
                    (pkg, "RAPL (PDH)".to_string(), rs.core_watts)
                } else {
                    let est = s.config.cpu_fallback_tdp_w * (0.18 + 0.82 * (cpu_usage as f64 / 100.0));
                    (est, "Estimated (TDP)".to_string(), Vec::new())
                }
            }
            None => {
                let est = s.config.cpu_fallback_tdp_w * (0.18 + 0.82 * (cpu_usage as f64 / 100.0));
                (est, "Estimated (TDP)".to_string(), Vec::new())
            }
        };

        let base_overhead_w = s.config.base_overhead_w.max(0.0);
        let eff = (s.config.psu_efficiency_pct.clamp(50.0, 99.0)) / 100.0;
        let gpu_w = if gpu.available { gpu.power_w } else { 0.0 };
        let dc_total_w = cpu_watts + gpu_w + base_overhead_w;
        let wall_watts = dc_total_w / eff;
        let psu_loss_w = (wall_watts - dc_total_w).max(0.0);

        let (current_rate, is_peak_tariff) = s.config.tariff.current_rate();
        let cost_per_hour = (wall_watts / 1000.0) * current_rate;

        if !first_sample {
            s.history
                .record_sample(dt, wall_watts, cpu_watts, gpu_w, current_rate);
            s.snapshot.session_seconds += dt;
            let kwh = (wall_watts * (dt / 3600.0)) / 1000.0;
            s.snapshot.session_kwh += kwh;
            s.snapshot.session_cost += kwh * current_rate;
        }
        first_sample = false;

        s.snapshot.cpu_name = cpu_name.clone();
        s.snapshot.cpu_source = cpu_source;
        s.snapshot.cpu_watts = cpu_watts;
        s.snapshot.cpu_usage_pct = cpu_usage;
        s.snapshot.cpu_core_watts = cpu_core_watts;
        s.snapshot.gpu = gpu;
        s.snapshot.base_overhead_w = base_overhead_w;
        s.snapshot.dc_total_w = dc_total_w;
        s.snapshot.psu_loss_w = psu_loss_w;
        s.snapshot.wall_watts = wall_watts;
        s.snapshot.current_rate = current_rate;
        s.snapshot.is_peak_tariff = is_peak_tariff;
        s.snapshot.cost_per_hour = cost_per_hour;
        s.snapshot.ram_used_gb = ram_used_gb;
        s.snapshot.ram_total_gb = ram_total_gb;

        push_ring(&mut s.snapshot.wall_history, wall_watts as f32);
        push_ring(&mut s.snapshot.cpu_history, cpu_watts as f32);
        push_ring(&mut s.snapshot.gpu_history, gpu_w as f32);

        if now.duration_since(last_save) >= Duration::from_secs(60) {
            let _ = s.history.save();
            last_save = now;
        }
        drop(s);
        if let Some(ref ctx) = egui_ctx {
            ctx.request_repaint();
        }
    }
}

fn push_ring(q: &mut VecDeque<f32>, val: f32) {
    if q.len() >= HISTORY_RING_LEN {
        q.pop_front();
    }
    q.push_back(val);
}
