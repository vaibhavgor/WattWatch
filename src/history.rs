use crate::config::{app_data_dir, history_path, TariffConfig};
use chrono::{Datelike, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DailyEntry {
    /// Total estimated wall energy in watt-hours (Wh)
    pub wall_wh: f64,
    /// CPU package energy in Wh
    pub cpu_wh: f64,
    /// GPU energy in Wh
    pub gpu_wh: f64,
    /// Accumulated cost in configured currency
    pub cost: f64,
    /// Total active monitoring seconds
    pub active_seconds: f64,
    /// Peak observed wall power in watts
    pub peak_wall_w: f64,
    /// Sum of wall_w * dt for weighted average calculation (identical to wall_wh * 3600)
    pub samples: u64,
}

impl DailyEntry {
    pub fn avg_wall_w(&self) -> f64 {
        if self.active_seconds > 0.0 {
            self.wall_wh * 3600.0 / self.active_seconds
        } else {
            0.0
        }
    }

    pub fn wall_kwh(&self) -> f64 {
        self.wall_wh / 1000.0
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnergyHistory {
    /// Map of "YYYY-MM-DD" -> DailyEntry
    pub days: BTreeMap<String, DailyEntry>,
}

impl EnergyHistory {
    pub fn load() -> Self {
        let path = history_path();
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(h) = serde_json::from_str::<EnergyHistory>(&raw) {
                return h;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = app_data_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("Failed to create data dir: {e}"))?;
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize history: {e}"))?;
        fs::write(history_path(), json).map_err(|e| format!("Failed to write history: {e}"))
    }

    pub fn today_key() -> String {
        Local::now().format("%Y-%m-%d").to_string()
    }

    pub fn record_sample(
        &mut self,
        dt_secs: f64,
        wall_w: f64,
        cpu_w: f64,
        gpu_w: f64,
        rate_per_kwh: f64,
    ) {
        if dt_secs <= 0.0 || dt_secs > 15.0 {
            // Skip suspicious pauses (e.g., sleep/wake jump)
            return;
        }
        let hours = dt_secs / 3600.0;
        let wall_wh = wall_w.max(0.0) * hours;
        let cpu_wh = cpu_w.max(0.0) * hours;
        let gpu_wh = gpu_w.max(0.0) * hours;
        let cost = (wall_wh / 1000.0) * rate_per_kwh.max(0.0);

        let entry = self.days.entry(Self::today_key()).or_default();
        entry.wall_wh += wall_wh;
        entry.cpu_wh += cpu_wh;
        entry.gpu_wh += gpu_wh;
        entry.cost += cost;
        entry.active_seconds += dt_secs;
        if wall_w > entry.peak_wall_w {
            entry.peak_wall_w = wall_w;
        }
        entry.samples += 1;

        // Keep last 400 days to stay tiny
        while self.days.len() > 400 {
            if let Some(first_key) = self.days.keys().next().cloned() {
                self.days.remove(&first_key);
            } else {
                break;
            }
        }
    }

    pub fn today(&self) -> DailyEntry {
        self.days.get(&Self::today_key()).cloned().unwrap_or_default()
    }

    pub fn this_month_totals(&self) -> (f64, f64, f64) {
        let now = Local::now();
        let prefix = format!("{:04}-{:02}-", now.year(), now.month());
        let mut kwh = 0.0;
        let mut cost = 0.0;
        let mut active_secs = 0.0;
        for (k, v) in &self.days {
            if k.starts_with(&prefix) {
                kwh += v.wall_kwh();
                cost += v.cost;
                active_secs += v.active_seconds;
            }
        }
        (kwh, cost, active_secs)
    }

    pub fn recent_days(&self, count: usize) -> Vec<(String, DailyEntry)> {
        let today = Local::now().date_naive();
        let mut out = Vec::with_capacity(count);
        for offset in (0..count).rev() {
            let d: NaiveDate = today - chrono::Duration::days(offset as i64);
            let key = d.format("%Y-%m-%d").to_string();
            let entry = self.days.get(&key).cloned().unwrap_or_default();
            out.push((key, entry));
        }
        out
    }

    /// Totals for the current billing cycle starting on `cycle_day` (1..=28).
    /// Returns `(kwh, cost, active_seconds)`.
    pub fn this_cycle_totals(&self, cycle_day: u8) -> (f64, f64, f64) {
        let now = Local::now().date_naive();
        let day = cycle_day.clamp(1, 28) as u32;
        let cycle_start = if now.day() >= day {
            NaiveDate::from_ymd_opt(now.year(), now.month(), day).unwrap_or(now)
        } else {
            let (py, pm) = if now.month() == 1 {
                (now.year() - 1, 12)
            } else {
                (now.year(), now.month() - 1)
            };
            NaiveDate::from_ymd_opt(py, pm, day).unwrap_or(now)
        };
        let start_key = cycle_start.format("%Y-%m-%d").to_string();

        let mut kwh = 0.0;
        let mut cost = 0.0;
        let mut active_secs = 0.0;
        for (k, v) in &self.days {
            if k >= &start_key {
                kwh += v.wall_kwh();
                cost += v.cost;
                active_secs += v.active_seconds;
            }
        }
        (kwh, cost, active_secs)
    }

    pub fn estimated_savings(&self, baseline_extra_w: f64, rate_per_kwh: f64, cycle_day: u8) -> f64 {
        let (_, _, active_secs) = self.this_cycle_totals(cycle_day);
        let extra_kwh = (baseline_extra_w.max(0.0) * (active_secs / 3600.0)) / 1000.0;
        extra_kwh * rate_per_kwh.max(0.0)
    }

    pub fn export_html(&self, tariff: &TariffConfig, baseline_extra_w: f64) -> Result<PathBuf, String> {
        let dir = app_data_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("Failed to create dir: {e}"))?;
        let out_path = dir.join(format!(
            "wattwatch-report-{}.html",
            Local::now().format("%Y%m%d-%H%M%S")
        ));
        let (cycle_kwh, cycle_cost, cycle_secs) =
            self.this_cycle_totals(tariff.tiered.billing_cycle_day);
        let (rate, _) = tariff.current_rate();
        let savings = self.estimated_savings(baseline_extra_w, rate, tariff.tiered.billing_cycle_day);
        let (energy, wh_fac, fixed, duty, est_bill) =
            tariff.tiered.estimate_bill(tariff.tiered.household_monthly_kwh);
        let sym = &tariff.currency_symbol;

        let mut rows = String::new();
        for (date, e) in self.days.iter().rev().take(31) {
            rows.push_str(&format!(
                "<tr><td>{date}</td><td>{:.3}</td><td>{:.1} W</td><td>{:.1} W</td><td>{:.2} h</td><td>{sym}{:.2}</td></tr>",
                e.wall_kwh(),
                e.avg_wall_w(),
                e.peak_wall_w,
                e.active_seconds / 3600.0,
                e.cost
            ));
        }

        let html = format!(
            r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>WattWatch Electricity Report</title>
<style>
body{{background:#0d1118;color:#eef2f8;font-family:'Segoe UI',system-ui,sans-serif;max-width:860px;margin:32px auto;padding:0 20px}}
h1{{margin:0 0 6px;font-size:24px}} .sub{{color:#94a3b8;font-size:13px;margin-bottom:20px}}
.grid{{display:grid;grid-template-columns:repeat(4,1fr);gap:12px;margin-bottom:20px}}
.card{{background:#141a24;border:1px solid #2a3446;border-radius:10px;padding:14px}}
.lbl{{color:#94a3b8;font-size:11px;text-transform:uppercase;letter-spacing:.05em}}
.val{{font-size:20px;font-weight:700;margin-top:4px}}
table{{width:100%;border-collapse:collapse;background:#141a24;border:1px solid #2a3446;border-radius:10px;overflow:hidden}}
th,td{{padding:9px 12px;text-align:left;border-bottom:1px solid #222a3a;font-size:13px}}
th{{color:#94a3b8;background:#1b2230;font-weight:600}}
.ok{{color:#34d399}} .blue{{color:#60a5fa}} .amber{{color:#fb923c}}
</style></head><body>
<h1>WattWatch Electricity Report</h1>
<div class="sub">Generated {now} · Billing cycle day {day} · {mode}</div>
<div class="grid">
  <div class="card"><div class="lbl">PC Energy (Cycle)</div><div class="val blue">{cycle_kwh:.2} kWh</div></div>
  <div class="card"><div class="lbl">PC Cost (Cycle)</div><div class="val ok">{sym}{cycle_cost:.2}</div></div>
  <div class="card"><div class="lbl">Est. Saved vs Always-Max</div><div class="val ok">{sym}{savings:.2}</div></div>
  <div class="card"><div class="lbl">Active Monitored</div><div class="val amber">{hrs:.1} hrs</div></div>
</div>
<div class="card" style="margin-bottom:20px">
  <div class="lbl">Household Bill Estimate ({hh:.0} u/mo)</div>
  <div class="val" style="margin:6px 0">{sym}{est_bill:.0}</div>
  <div class="sub" style="margin:0">Energy {sym}{energy:.0} + Delivery/Surcharge {sym}{wh_fac:.0} + Fixed {sym}{fixed:.0} + Tax {sym}{duty:.0} · Marginal Rate: {sym}{rate:.2}/kWh</div>
</div>
<table><thead><tr><th>Date</th><th>kWh</th><th>Avg W</th><th>Peak W</th><th>Active</th><th>Cost</th></tr></thead><tbody>
{rows}
</tbody></table></body></html>"#,
            now = Local::now().format("%Y-%m-%d %H:%M"),
            day = tariff.tiered.billing_cycle_day,
            mode = tariff.mode_badge(),
            hrs = cycle_secs / 3600.0,
            hh = tariff.tiered.household_monthly_kwh,
        );
        fs::write(&out_path, html).map_err(|e| format!("Failed to write HTML report: {e}"))?;
        Ok(out_path)
    }

    pub fn export_csv(&self) -> Result<PathBuf, String> {
        let dir = app_data_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("Failed to create dir: {e}"))?;
        let out_path = dir.join(format!(
            "wattwatch-export-{}.csv",
            Local::now().format("%Y%m%d-%H%M%S")
        ));
        let mut csv = String::from(
            "Date,Wall_kWh,CPU_kWh,GPU_kWh,Avg_Wall_W,Peak_Wall_W,Active_Hours,Cost\n",
        );
        for (date, e) in &self.days {
            csv.push_str(&format!(
                "{},{:.4},{:.4},{:.4},{:.2},{:.2},{:.2},{:.4}\n",
                date,
                e.wall_kwh(),
                e.cpu_wh / 1000.0,
                e.gpu_wh / 1000.0,
                e.avg_wall_w(),
                e.peak_wall_w,
                e.active_seconds / 3600.0,
                e.cost
            ));
        }
        fs::write(&out_path, csv).map_err(|e| format!("Failed to write CSV: {e}"))?;
        Ok(out_path)
    }

    pub fn clear(&mut self) {
        self.days.clear();
    }
}
