use crate::config::{app_data_dir, AppConfig, GameProfile, OptimizationMode, RateMode, TrayIconStyle};
use crate::display;
use crate::history::EnergyHistory;
use crate::ipc::{read_live_snapshot, send_command, DaemonCommand};
use crate::optimizer::{aspm_label, boost_mode_label, list_power_plans, plan_description, set_active_plan, PowerPlan};
use crate::sensors::{gpu_nvml, PowerSnapshot};
use crate::startup;
use crate::sys_monitor::{
    optimize_ram, sample_system_monitor, trim_single_process, SysMonitorSnapshot,
};
use chrono::{Datelike, Local};
use egui::{
    Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Layout, Margin,
    Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, ViewportCommand,
};
use std::collections::VecDeque;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const BG_BASE: Color32 = Color32::from_rgb(13, 17, 24);
const BG_CARD: Color32 = Color32::from_rgb(20, 26, 36);
const BG_ELEVATED: Color32 = Color32::from_rgb(27, 34, 48);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 52, 70);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 242, 248);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);
const COLOR_ECO: Color32 = Color32::from_rgb(52, 211, 153);
const COLOR_BALANCED: Color32 = Color32::from_rgb(96, 165, 250);
const COLOR_PERF: Color32 = Color32::from_rgb(251, 146, 60);
const COLOR_CUSTOM: Color32 = Color32::from_rgb(192, 132, 252);
const COLOR_DANGER: Color32 = Color32::from_rgb(248, 113, 113);
const COLOR_PSU: Color32 = Color32::from_rgb(100, 116, 139);
const COLOR_OVERHEAD: Color32 = Color32::from_rgb(129, 140, 248);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Live,
    Optimizer,
    Rates,
    System,
    Settings,
}

pub struct WattWatchApp {
    config: AppConfig,
    snapshot: PowerSnapshot,
    history: EnergyHistory,
    plans: Vec<PowerPlan>,
    tab: Tab,
    /// Strictly lazy: `None` whenever the user is NOT on the System tab!
    sys_snap: Option<SysMonitorSnapshot>,
    last_sys_poll: Instant,
    last_ipc_poll: Instant,
    last_hist_poll: Instant,
    status_msg: String,
    status_is_err: bool,
    status_until: Instant,
    edit_profile_mode: OptimizationMode,
    new_game_exe: String,
    new_game_plan_guid: String,
    new_game_gpu_w: u32,
    supported_hz: Vec<u32>,
    elevated_task_installed: bool,
    plug_idle_w: f64,
    plug_idle_dc_w: f64,
    plug_load_w: f64,
    plug_load_dc_w: f64,
    seen_focus: bool,
}

impl WattWatchApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts_and_theme(&cc.egui_ctx);

        let mut config = AppConfig::load();
        let elevated_task_installed = startup::is_elevated_task_installed();
        config.start_with_windows = startup::is_enabled() || elevated_task_installed;
        let snapshot = read_live_snapshot().unwrap_or_default();
        let history = EnergyHistory::load();
        let plans = list_power_plans();
        let supported_hz = display::supported_refresh_rates();
        let default_game_plan = config.auto_opt.gaming_plan_guid.clone();

        if config.keep_window_on_top {
            cc.egui_ctx
                .send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        }

        Self {
            config,
            snapshot,
            history,
            plans,
            tab: Tab::Live,
            sys_snap: None,
            last_sys_poll: Instant::now() - Duration::from_secs(10),
            last_ipc_poll: Instant::now(),
            last_hist_poll: Instant::now(),
            status_msg: String::new(),
            status_is_err: false,
            status_until: Instant::now(),
            edit_profile_mode: OptimizationMode::Eco,
            new_game_exe: String::new(),
            new_game_plan_guid: default_game_plan,
            new_game_gpu_w: 170,
            supported_hz,
            elevated_task_installed,
            plug_idle_w: 62.0,
            plug_idle_dc_w: 25.0,
            plug_load_w: 240.0,
            plug_load_dc_w: 185.0,
            seen_focus: false,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_err: bool) {
        self.status_msg = msg.into();
        self.status_is_err = is_err;
        self.status_until = Instant::now() + Duration::from_secs(6);
    }

    fn save_and_notify_daemon(&self) {
        let _ = self.config.save();
        send_command(&DaemonCommand::ReloadConfig);
    }

    fn set_mode(&mut self, mode: OptimizationMode) {
        self.config.active_mode = mode;
        let _ = self.config.save();
        send_command(&DaemonCommand::SetMode { mode });
        self.plans = list_power_plans();
        self.set_status(format!("Switched to {} mode", mode.label()), false);
    }

    fn toggle_startup(&mut self, enable: bool) {
        match startup::set_enabled(enable) {
            Ok(()) => {
                self.config.start_with_windows = enable;
                self.save_and_notify_daemon();
                self.set_status(
                    if enable {
                        "Added WattWatch to Windows startup (starts in tray)"
                    } else {
                        "Removed WattWatch from Windows startup"
                    },
                    false,
                );
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn run_ram_optimize(&mut self) {
        let (trimmed, freed_mb) = optimize_ram();
        if self.tab == Tab::System {
            self.sys_snap = Some(sample_system_monitor());
            self.last_sys_poll = Instant::now();
        }
        self.set_status(
            format!("Optimized RAM: trimmed {trimmed} processes (freed ~{freed_mb:.1} MB)"),
            false,
        );
    }

    fn projected_monthly_cost(&self, today: &crate::history::DailyEntry, month_cost: f64) -> f64 {
        let now = Local::now();
        let day = now.day().max(1) as f64;
        let days_in_month = days_in_current_month() as f64;
        let base_projection = if month_cost > 0.0 && day >= 2.0 {
            (month_cost / day) * days_in_month
        } else if today.active_seconds > 10.0 {
            let avg_kw = today.avg_wall_w() / 1000.0;
            avg_kw * 8.0 * self.config.tariff.current_rate().0 * days_in_month
        } else {
            0.0
        };
        let fixed = match self.config.tariff.mode {
            RateMode::TieredSlabs => self.config.tariff.tiered.fixed_charge(),
            _ => self.config.tariff.fixed_monthly_charge.max(0.0),
        };
        base_projection + fixed
    }
}

impl eframe::App for WattWatchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();

        // Poll latest telemetry written by the tiny Win32 tray daemon
        if now.duration_since(self.last_ipc_poll) >= Duration::from_millis(800) {
            self.last_ipc_poll = now;
            if let Some(snap) = read_live_snapshot() {
                self.snapshot = snap;
            }
        }

        // Refresh history gently (faster on Rates tab)
        let hist_interval = if self.tab == Tab::Rates {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(15)
        };
        if now.duration_since(self.last_hist_poll) >= hist_interval {
            self.last_hist_poll = now;
            self.history = EnergyHistory::load();
        }

        // Strictly lazy System Monitor: ONLY runs while the System tab is open!
        if self.tab == Tab::System {
            if self.sys_snap.is_none() || now.duration_since(self.last_sys_poll) >= Duration::from_millis(1500) {
                self.sys_snap = Some(sample_system_monitor());
                self.last_sys_poll = now;
            }
        } else if self.sys_snap.is_some() {
            // Immediately release process snapshot memory upon leaving the System tab
            self.sys_snap = None;
        }

        ctx.request_repaint_after(Duration::from_millis(600));

        // Optional Windows flyout behavior: close popup when clicking outside
        if self.config.auto_close_on_blur {
            let focused = ctx.input(|i| i.focused);
            if focused {
                self.seen_focus = true;
            } else if self.seen_focus {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }

        let today = self.history.today();
        let month = self
            .history
            .this_cycle_totals(self.config.tariff.tiered.billing_cycle_day);
        let snap = self.snapshot.clone();

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_BASE).inner_margin(Margin::same(12)))
            .show(ctx, |ui| {
                self.draw_header(ui, ctx, &snap);
                ui.add_space(8.0);
                self.draw_tabs(ui);
                ui.add_space(8.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Live => self.draw_live_tab(ui, &snap, &today, month),
                        Tab::Optimizer => self.draw_optimizer_tab(ui, &snap),
                        Tab::Rates => self.draw_rates_tab(ui, &today, month),
                        Tab::System => self.draw_system_tab(ui),
                        Tab::Settings => self.draw_settings_tab(ui, ctx),
                    });

                if !self.status_msg.is_empty() && Instant::now() < self.status_until {
                    ui.add_space(4.0);
                    let color = if self.status_is_err {
                        COLOR_DANGER
                    } else {
                        COLOR_ECO
                    };
                    Frame::new()
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.5)))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&self.status_msg).size(11.5).color(color));
                        });
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.config.save();
        send_command(&DaemonCommand::ReloadConfig);
    }
}

impl WattWatchApp {
    fn draw_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, snap: &PowerSnapshot) {
        let mode_color = mode_color(self.config.active_mode);
        Frame::new()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{:.1} W", snap.wall_watts))
                                    .size(26.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.add_space(4.0);
                            badge(ui, self.config.tariff.mode_badge(), COLOR_OVERHEAD);
                            if snap.is_peak_tariff {
                                badge(ui, "PEAK", COLOR_DANGER);
                            }
                        });
                        let slab_note = if self.config.tariff.mode == RateMode::TieredSlabs {
                            format!(
                                " ({})",
                                self.config
                                    .tariff
                                    .tiered
                                    .active_slab_label(self.config.tariff.tiered.household_monthly_kwh)
                            )
                        } else {
                            String::new()
                        };
                        ui.label(
                            RichText::new(format!(
                                "{}/hr  ·  {}/kWh{}  ·  DC {:.1} W",
                                self.config.tariff.format_money(snap.cost_per_hour),
                                self.config.tariff.format_money_2dp(snap.current_rate),
                                slab_note,
                                snap.dc_total_w
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(RichText::new("Tray").size(11.0).color(TEXT_MUTED))
                            .on_hover_text("Close UI to free GPU/OpenGL RAM (keeps tray daemon running)")
                            .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        ui.add_space(4.0);
                        badge(ui, self.config.active_mode.label(), mode_color);
                    });
                });
            });
    }

    fn draw_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let items = [
                (Tab::Live, "Live"),
                (Tab::Optimizer, "Optimizer"),
                (Tab::Rates, "Rates"),
                (Tab::System, "System"),
                (Tab::Settings, "Settings"),
            ];
            let avail = ui.available_width();
            let gap = 5.0;
            let btn_w = (avail - gap * (items.len() as f32 - 1.0)) / items.len() as f32;

            for (tab, label) in items {
                let selected = self.tab == tab;
                let fill = if selected {
                    COLOR_BALANCED.gamma_multiply(0.18)
                } else {
                    BG_CARD
                };
                let stroke = if selected {
                    Stroke::new(1.0_f32, COLOR_BALANCED)
                } else {
                    Stroke::new(1.0_f32, BORDER_SUBTLE)
                };
                let text_col = if selected { TEXT_PRIMARY } else { TEXT_MUTED };
                let btn = egui::Button::new(RichText::new(label).size(11.5).color(text_col))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(btn_w, 28.0));
                if ui.add(btn).clicked() {
                    self.tab = tab;
                }
            }
        });
    }

    fn draw_live_tab(
        &mut self,
        ui: &mut egui::Ui,
        snap: &PowerSnapshot,
        today: &crate::history::DailyEntry,
        month: (f64, f64, f64),
    ) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Quick Mode").size(12.0).strong().color(TEXT_MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button("Optimize RAM")
                        .on_hover_text("Safely trim unused working-set RAM from running apps")
                        .clicked()
                    {
                        self.run_ram_optimize();
                    }
                    let mut auto = self.config.auto_opt.enabled;
                    if ui
                        .checkbox(&mut auto, RichText::new("Auto").size(11.5).color(TEXT_MUTED))
                        .changed()
                    {
                        self.config.auto_opt.enabled = auto;
                        self.save_and_notify_daemon();
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let modes = [
                    OptimizationMode::Eco,
                    OptimizationMode::Balanced,
                    OptimizationMode::Performance,
                ];
                let w = (ui.available_width() - 12.0) / 3.0;
                for m in modes {
                    let active = self.config.active_mode == m;
                    let col = mode_color(m);
                    let btn = egui::Button::new(
                        RichText::new(m.label())
                            .size(12.5)
                            .strong()
                            .color(if active { BG_BASE } else { TEXT_PRIMARY }),
                    )
                    .fill(if active { col } else { BG_ELEVATED })
                    .stroke(Stroke::new(1.0_f32, if active { col } else { BORDER_SUBTLE }))
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(w, 30.0));
                    if ui.add(btn).on_hover_text(m.short_desc()).clicked() {
                        self.set_mode(m);
                    }
                }
            });
        });

        ui.add_space(8.0);

        let (month_kwh, month_cost, _) = month;
        let proj = self.projected_monthly_cost(today, month_cost);
        let est_saved = self.history.estimated_savings(
            self.config.baseline_extra_w,
            snap.current_rate,
            self.config.tariff.tiered.billing_cycle_day,
        );
        ui.columns(3, |cols| {
            stat_tile(
                &mut cols[0],
                "TODAY",
                &self.config.tariff.format_money_2dp(today.cost),
                &format!("{:.3} kWh · peak {:.0} W", today.wall_kwh(), today.peak_wall_w),
                COLOR_ECO,
            );
            stat_tile(
                &mut cols[1],
                "THIS CYCLE",
                &self.config.tariff.format_money_2dp(month_cost),
                &format!(
                    "{:.2} kWh · saved {}",
                    month_kwh,
                    self.config.tariff.format_money_2dp(est_saved)
                ),
                COLOR_BALANCED,
            );
            stat_tile(
                &mut cols[2],
                "EST. MONTHLY",
                &self.config.tariff.format_money(proj),
                &if self.config.tariff.monthly_budget > 0.0 {
                    format!(
                        "{:.0}% of budget",
                        (proj / self.config.tariff.monthly_budget) * 100.0
                    )
                } else {
                    "projected".to_string()
                },
                if self.config.tariff.monthly_budget > 0.0
                    && proj > self.config.tariff.monthly_budget
                {
                    COLOR_DANGER
                } else {
                    COLOR_PERF
                },
            );
        });

        if self.config.tariff.mode == RateMode::TieredSlabs {
            if let Some((limit, rem, next_rate)) = self
                .config
                .tariff
                .tiered
                .next_slab_warning(self.config.tariff.tiered.household_monthly_kwh)
            {
                let sym = &self.config.tariff.currency_symbol;
                ui.add_space(6.0);
                Frame::new()
                    .fill(COLOR_PERF.gamma_multiply(0.14))
                    .stroke(Stroke::new(1.0_f32, COLOR_PERF))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(9, 6))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Slab alert: only {rem:.0} units left before {limit:.0} u slab (energy jumps to {sym}{next_rate:.2}/kWh)!"
                            ))
                            .size(11.0)
                            .strong()
                            .color(COLOR_PERF),
                        );
                    });
            }
        }

        ui.add_space(8.0);

        card(ui, |ui| {
            ui.label(
                RichText::new("Power Breakdown")
                    .size(12.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            let total = snap.wall_watts.max(1.0);
            let gpu_w = if snap.gpu.available { snap.gpu.power_w } else { 0.0 };
            let segments = [
                ("CPU", snap.cpu_watts, COLOR_BALANCED),
                ("GPU", gpu_w, COLOR_PERF),
                ("System", snap.base_overhead_w, COLOR_OVERHEAD),
                ("PSU Loss", snap.psu_loss_w, COLOR_PSU),
            ];
            draw_stacked_bar(ui, &segments, total);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for (name, watts, col) in segments {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, col);
                        ui.label(
                            RichText::new(format!("{name}: {watts:.1} W"))
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.add_space(6.0);
                }
            });
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Live Wattage (Last 5 min)")
                        .size(12.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let max_w = snap.wall_history.iter().copied().fold(0.0f32, f32::max);
                    ui.label(
                        RichText::new(format!("Max {:.0} W", max_w))
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
            });
            ui.add_space(4.0);
            draw_sparkline(
                ui,
                &snap.wall_history,
                &snap.cpu_history,
                &snap.gpu_history,
                80.0,
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("● Wall").size(10.5).color(COLOR_ECO));
                ui.label(RichText::new("● CPU").size(10.5).color(COLOR_BALANCED));
                ui.label(RichText::new("● GPU").size(10.5).color(COLOR_PERF));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Session: {:.1} min · {:.4} kWh ({})",
                            snap.session_seconds / 60.0,
                            snap.session_kwh,
                            self.config.tariff.format_money(snap.session_cost)
                        ))
                        .size(10.5)
                        .color(TEXT_MUTED),
                    );
                });
            });
        });

        ui.add_space(8.0);

        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CPU").size(12.0).strong().color(COLOR_BALANCED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(&snap.cpu_source).size(10.0).color(TEXT_MUTED));
                    });
                });
                ui.label(
                    RichText::new(format!("{:.1} W", snap.cpu_watts))
                        .size(19.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{:.0}% load · RAM {:.1}/{:.1} GB",
                        snap.cpu_usage_pct, snap.ram_used_gb, snap.ram_total_gb
                    ))
                    .size(10.5)
                    .color(TEXT_MUTED),
                );
                if !snap.cpu_core_watts.is_empty() {
                    ui.add_space(4.0);
                    let max_core = snap
                        .cpu_core_watts
                        .iter()
                        .map(|(_, w)| *w)
                        .fold(2.0f64, f64::max);
                    ui.horizontal(|ui| {
                        for (lbl, w) in &snap.cpu_core_watts {
                            let frac = (*w / max_core).clamp(0.05, 1.0) as f32;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(11.0, 22.0), Sense::hover());
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(2), BG_ELEVATED);
                            let fill_rect = Rect::from_min_max(
                                Pos2::new(rect.left(), rect.bottom() - rect.height() * frac),
                                rect.right_bottom(),
                            );
                            ui.painter()
                                .rect_filled(fill_rect, CornerRadius::same(2), COLOR_BALANCED);
                            resp.on_hover_text(format!("{lbl}: {w:.2} W"));
                        }
                    });
                }
            });

            card(&mut cols[1], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GPU").size(12.0).strong().color(COLOR_PERF));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(if snap.gpu.available {
                                snap.gpu.source.as_str()
                            } else {
                                "N/A"
                            })
                            .size(10.0)
                            .color(TEXT_MUTED),
                        );
                    });
                });
                if snap.gpu.available {
                    ui.label(
                        RichText::new(format!("{:.1} W", snap.gpu.power_w))
                            .size(19.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    )
                    .on_hover_text(&snap.gpu.name);
                    ui.label(
                        RichText::new(format!(
                            "{:.0}% load · {:.0}°C · Lim {:.0} W",
                            snap.gpu.util_pct, snap.gpu.temp_c, snap.gpu.power_limit_w
                        ))
                        .size(10.5)
                        .color(TEXT_MUTED),
                    );
                    ui.label(
                        RichText::new(format!(
                            "VRAM {:.1} / {:.1} GB",
                            snap.gpu.vram_used_mb / 1024.0,
                            snap.gpu.vram_total_mb / 1024.0
                        ))
                        .size(10.5)
                        .color(TEXT_MUTED),
                    );
                } else {
                    ui.label(
                        RichText::new("No NVIDIA GPU detected")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                }
            });
        });
    }

    fn draw_system_tab(&mut self, ui: &mut egui::Ui) {
        let Some(sys) = self.sys_snap.clone() else {
            ui.label(RichText::new("Loading system monitor...").color(TEXT_MUTED));
            return;
        };
        let mut do_optimize = false;

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("System Monitor (Active Only on This Tab)")
                            .size(12.5)
                            .strong()
                            .color(COLOR_ECO),
                    );
                    ui.label(
                        RichText::new(format!(
                            "RAM: {:.2} / {:.2} GB ({}% used · {:.2} GB free) · {} processes",
                            sys.ram_used_gb,
                            sys.ram_total_gb,
                            sys.ram_load_pct,
                            sys.ram_avail_gb,
                            sys.process_count
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .button(
                            RichText::new("Optimize RAM")
                                .size(12.0)
                                .strong()
                                .color(BG_BASE),
                        )
                        .on_hover_text("Trim unused working-set pages from accessible processes")
                        .clicked()
                    {
                        do_optimize = true;
                    }
                });
            });
            ui.add_space(6.0);

            let frac = (sys.ram_load_pct as f32 / 100.0).clamp(0.0, 1.0);
            let bar_col = if sys.ram_load_pct >= 85 {
                COLOR_DANGER
            } else if sys.ram_load_pct >= 65 {
                COLOR_PERF
            } else {
                COLOR_ECO
            };
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(4), BG_ELEVATED);
            let fill = Rect::from_min_max(
                rect.min,
                Pos2::new(rect.left() + rect.width() * frac, rect.bottom()),
            );
            ui.painter().rect_filled(fill, CornerRadius::same(4), bar_col);

            if !sys.disks.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for d in &sys.disks {
                        badge(
                            ui,
                            &format!("{} {:.0}/{:.0} GB", d.drive, d.used_gb, d.total_gb),
                            COLOR_BALANCED,
                        );
                    }
                });
            }
        });

        ui.add_space(8.0);

        let procs = sys.top_processes.clone();
        let mut trimmed_msg: Option<String> = None;

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Top Processes by RAM")
                        .size(12.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Refresh").clicked() {
                        self.sys_snap = Some(sample_system_monitor());
                        self.last_sys_poll = Instant::now();
                    }
                });
            });
            ui.add_space(4.0);

            egui::Grid::new("proc_grid")
                .striped(true)
                .num_columns(5)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Process").size(10.5).strong().color(TEXT_MUTED));
                    ui.label(RichText::new("PID").size(10.5).strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Thr").size(10.5).strong().color(TEXT_MUTED));
                    ui.label(RichText::new("RAM").size(10.5).strong().color(TEXT_MUTED));
                    ui.label(RichText::new("Action").size(10.5).strong().color(TEXT_MUTED));
                    ui.end_row();

                    for p in &procs {
                        let short_name = if p.name.len() > 22 {
                            format!("{}…", &p.name[..21])
                        } else {
                            p.name.clone()
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(short_name).size(11.0).color(TEXT_PRIMARY))
                                .on_hover_text(&p.name);
                            if let Some(tag) = p.hog_tag {
                                let col = if tag == "BG HOG" { COLOR_PERF } else { COLOR_DANGER };
                                badge(ui, tag, col);
                            }
                        });
                        ui.label(RichText::new(format!("{}", p.pid)).size(10.5).color(TEXT_MUTED));
                        ui.label(RichText::new(format!("{}", p.threads)).size(10.5).color(TEXT_MUTED));
                        ui.label(
                            RichText::new(format!("{:.0} MB", p.ram_mb))
                                .size(11.0)
                                .strong()
                                .color(if p.ram_mb >= 500.0 {
                                    COLOR_PERF
                                } else {
                                    TEXT_PRIMARY
                                }),
                        );
                        if ui.small_button("Trim").clicked() {
                            if trim_single_process(p.pid) {
                                trimmed_msg = Some(format!("Trimmed {} (PID {})", p.name, p.pid));
                            } else {
                                trimmed_msg = Some(format!("Protected/inaccessible: {}", p.name));
                            }
                        }
                        ui.end_row();
                    }
                });
        });

        if do_optimize {
            self.run_ram_optimize();
        } else if let Some(m) = trimmed_msg {
            self.set_status(m, false);
            self.sys_snap = Some(sample_system_monitor());
            self.last_sys_poll = Instant::now();
        }
    }

    fn draw_optimizer_tab(&mut self, ui: &mut egui::Ui, snap: &PowerSnapshot) {
        card(ui, |ui| {
            ui.label(
                RichText::new("Power & Performance Profiles")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            let modes = [
                OptimizationMode::Eco,
                OptimizationMode::Balanced,
                OptimizationMode::Performance,
                OptimizationMode::Custom,
            ];
            ui.columns(2, |cols| {
                for (idx, m) in modes.into_iter().enumerate() {
                    let ui_col = &mut cols[idx % 2];
                    let active = self.config.active_mode == m;
                    let col = mode_color(m);
                    let prof = self.config.profiles.get(m);
                    let summary = format!(
                        "CPU {}–{}% · {} · GPU {} W",
                        prof.cpu_min_pct,
                        prof.cpu_max_pct,
                        boost_mode_label(prof.cpu_boost_mode),
                        prof.gpu_power_limit_w
                    );

                    Frame::new()
                        .fill(if active { col.gamma_multiply(0.14) } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            if active { 1.4_f32 } else { 1.0_f32 },
                            if active { col } else { BORDER_SUBTLE },
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui_col, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(m.label()).size(13.0).strong().color(col));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button(if active { "Active" } else { "Apply" })
                                        .clicked()
                                    {
                                        self.set_mode(m);
                                    }
                                });
                            });
                            ui.label(RichText::new(m.short_desc()).size(10.5).color(TEXT_MUTED));
                            ui.label(RichText::new(summary).size(10.0).color(TEXT_MUTED));
                        });
                    ui_col.add_space(6.0);
                }
            });
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Smart Auto-Switcher (Game / Idle / Work)")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    changed |= ui
                        .checkbox(&mut self.config.auto_opt.enabled, "Enabled")
                        .changed();
                });
            });
            ui.add_space(4.0);
            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.detect_games,
                    "Auto-switch to Gaming plan when a game runs (D3D fullscreen / Steam / Epic / Riot / Xbox)",
                )
                .changed();

            let plans_for_gaming = self.plans.clone();
            let gaming_plan_name = plans_for_gaming
                .iter()
                .find(|p| p.guid.eq_ignore_ascii_case(&self.config.auto_opt.gaming_plan_guid))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Select gaming plan".to_string());
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                ui.label(RichText::new("Gaming plan:").size(11.0).color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("gaming_plan_combo")
                    .selected_text(gaming_plan_name)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for p in &plans_for_gaming {
                            if ui
                                .selectable_value(
                                    &mut self.config.auto_opt.gaming_plan_guid,
                                    p.guid.clone(),
                                    &p.name,
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.add_space(18.0);
                ui.label(RichText::new("Extra game exes:").size(11.0).color(TEXT_MUTED));
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut self.config.auto_opt.custom_game_exes)
                            .hint_text("e.g. javaw.exe, mygame.exe")
                            .desired_width(210.0),
                    )
                    .changed();
            });

            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.eco_on_idle,
                    "Switch to Power saver (Eco) when idle → wake instantly to Balanced on activity",
                )
                .changed();
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                changed |= ui
                    .checkbox(
                        &mut self.config.auto_opt.idle_uses_input_timer,
                        "Use mouse/keyboard idle",
                    )
                    .changed();
                ui.label(RichText::new("after (s):").size(11.0).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(
                        &mut self.config.auto_opt.idle_seconds,
                        15..=900,
                    ))
                    .changed();
            });

            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.boost_on_heavy_load,
                    "Also boost to Gaming on sustained heavy CPU/GPU load",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.eco_on_peak_tariff,
                    "Switch to Eco during peak electricity tariff hours",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.apply_gpu_limit,
                    "Also apply GPU power limit on mode change (requires Admin / Elevated Task)",
                )
                .changed();

            ui.add_space(4.0);
            changed |= ui
                .checkbox(
                    &mut self.config.auto_opt.switch_refresh_rate,
                    "Auto-switch monitor refresh rate (60 Hz in Eco ↔ Max Hz on Balanced/Gaming)",
                )
                .changed();
            if self.config.auto_opt.switch_refresh_rate && !self.supported_hz.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new("Eco Hz:").size(11.0).color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("eco_hz_combo")
                        .selected_text(format!("{} Hz", self.config.auto_opt.eco_refresh_hz))
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            for &hz in &self.supported_hz {
                                changed |= ui
                                    .selectable_value(
                                        &mut self.config.auto_opt.eco_refresh_hz,
                                        hz,
                                        format!("{hz} Hz"),
                                    )
                                    .changed();
                            }
                        });
                    ui.label(RichText::new("Active Hz:").size(11.0).color(TEXT_MUTED));
                    let active_lbl = if self.config.auto_opt.active_refresh_hz == 0 {
                        "Auto Max".to_string()
                    } else {
                        format!("{} Hz", self.config.auto_opt.active_refresh_hz)
                    };
                    egui::ComboBox::from_id_salt("active_hz_combo")
                        .selected_text(active_lbl)
                        .width(96.0)
                        .show_ui(ui, |ui| {
                            changed |= ui
                                .selectable_value(
                                    &mut self.config.auto_opt.active_refresh_hz,
                                    0,
                                    "Auto Max",
                                )
                                .changed();
                            for &hz in &self.supported_hz {
                                changed |= ui
                                    .selectable_value(
                                        &mut self.config.auto_opt.active_refresh_hz,
                                        hz,
                                        format!("{hz} Hz"),
                                    )
                                    .changed();
                            }
                        });
                });
            }

            ui.horizontal(|ui| {
                changed |= ui
                    .checkbox(
                        &mut self.config.auto_opt.hotkey_enabled,
                        "Global hotkey Ctrl+Alt+P (cycle modes)",
                    )
                    .changed();
                ui.label(RichText::new("GPU alert °C:").size(11.0).color(TEXT_MUTED));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.config.auto_opt.gpu_temp_alert_c)
                            .range(0.0..=95.0)
                            .suffix("°C"),
                    )
                    .changed();
            });

            if changed {
                self.save_and_notify_daemon();
            }
        });

        ui.add_space(8.0);

        // Per-game profiles card
        card(ui, |ui| {
            ui.label(
                RichText::new("Per-Game Profiles (Optional Overrides)")
                    .size(12.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new("Assign a specific power plan & RTX watt limit for any game .exe")
                    .size(10.0)
                    .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            let mut changed = false;
            let mut remove_idx: Option<usize> = None;
            let plans_ref = self.plans.clone();
            for (i, gp) in self.config.auto_opt.game_profiles.iter().enumerate() {
                let pname = plans_ref
                    .iter()
                    .find(|p| p.guid.eq_ignore_ascii_case(&gp.plan_guid))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Default");
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&gp.exe_name).size(11.0).strong().color(COLOR_BALANCED));
                    ui.label(
                        RichText::new(format!("→ {pname} · {} W", gp.gpu_limit_w))
                            .size(10.5)
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            remove_idx = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = remove_idx {
                self.config.auto_opt.game_profiles.remove(i);
                changed = true;
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_game_exe)
                        .hint_text("cs2.exe")
                        .desired_width(115.0),
                );
                let sel_name = plans_ref
                    .iter()
                    .find(|p| p.guid.eq_ignore_ascii_case(&self.new_game_plan_guid))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Plan".to_string());
                egui::ComboBox::from_id_salt("new_game_plan")
                    .selected_text(sel_name)
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for p in &plans_ref {
                            ui.selectable_value(&mut self.new_game_plan_guid, p.guid.clone(), &p.name);
                        }
                    });
                ui.add(
                    egui::DragValue::new(&mut self.new_game_gpu_w)
                        .range(100..=170)
                        .suffix(" W"),
                );
                if ui.small_button("Add").clicked() {
                    let exe = self.new_game_exe.trim().to_string();
                    if !exe.is_empty() {
                        self.config.auto_opt.game_profiles.push(GameProfile {
                            exe_name: exe,
                            plan_guid: self.new_game_plan_guid.clone(),
                            gpu_limit_w: self.new_game_gpu_w,
                        });
                        self.new_game_exe.clear();
                        changed = true;
                    }
                }
            });
            if changed {
                self.save_and_notify_daemon();
            }
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Edit Profile Settings")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for m in [
                        OptimizationMode::Custom,
                        OptimizationMode::Performance,
                        OptimizationMode::Balanced,
                        OptimizationMode::Eco,
                    ] {
                        if ui
                            .selectable_label(self.edit_profile_mode == m, m.label())
                            .clicked()
                        {
                            self.edit_profile_mode = m;
                        }
                    }
                });
            });
            ui.add_space(6.0);

            let mut changed = false;
            let edit_mode = self.edit_profile_mode;
            let plans_clone = self.plans.clone();
            let prof = self.config.profiles.get_mut(edit_mode);

            let selected_plan_name = plans_clone
                .iter()
                .find(|p| p.guid.eq_ignore_ascii_case(&prof.preferred_plan_guid))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Auto-match by mode".to_string());

            ui.horizontal(|ui| {
                ui.label(RichText::new("Windows Plan").size(11.5).color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("plan_combo")
                    .selected_text(selected_plan_name)
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for p in &plans_clone {
                            let label = if p.active {
                                format!("{} ★", p.name)
                            } else {
                                p.name.clone()
                            };
                            if ui
                                .selectable_value(
                                    &mut prof.preferred_plan_guid,
                                    p.guid.clone(),
                                    label,
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label(RichText::new("CPU Min %").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut prof.cpu_min_pct, 5..=100))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("CPU Max %").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut prof.cpu_max_pct, 20..=100))
                    .changed();
            });
            if prof.cpu_max_pct < prof.cpu_min_pct {
                prof.cpu_max_pct = prof.cpu_min_pct;
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new("CPU Boost").size(11.5).color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("boost_combo")
                    .selected_text(boost_mode_label(prof.cpu_boost_mode))
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for b in 0..=4u8 {
                            if ui
                                .selectable_value(&mut prof.cpu_boost_mode, b, boost_mode_label(b))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label(RichText::new("PCIe ASPM").size(11.5).color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("aspm_combo")
                    .selected_text(aspm_label(prof.pcie_aspm))
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for a in 0..=2u8 {
                            if ui
                                .selectable_value(&mut prof.pcie_aspm, a, aspm_label(a))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            let gpu_min = if snap.gpu.min_limit_w > 0.0 {
                snap.gpu.min_limit_w as u32
            } else {
                80
            };
            let gpu_max = if snap.gpu.max_limit_w > 0.0 {
                snap.gpu.max_limit_w as u32
            } else {
                350
            };
            let mut gpu_w = prof.gpu_power_limit_w.clamp(gpu_min, gpu_max);
            let mut gpu_status: Option<Result<String, String>> = None;
            ui.horizontal(|ui| {
                ui.label(RichText::new("GPU Limit (W)").size(11.5).color(TEXT_MUTED));
                if ui.add(egui::Slider::new(&mut gpu_w, gpu_min..=gpu_max)).changed() {
                    prof.gpu_power_limit_w = gpu_w;
                    changed = true;
                }
                if ui.small_button("Set Now").clicked() {
                    gpu_status = Some(gpu_nvml::set_gpu_power_limit_cli(gpu_w));
                }
            });

            if changed {
                self.save_and_notify_daemon();
            }
            if let Some(res) = gpu_status {
                match res {
                    Ok(m) => self.set_status(m, false),
                    Err(e) => self.set_status(e, true),
                }
            }

            ui.add_space(4.0);
            if ui.button(format!("Apply {} Profile Now", edit_mode.label())).clicked() {
                self.set_mode(edit_mode);
            }
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Installed Power Plans (One-Click Switch)")
                        .size(12.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Refresh").clicked() {
                        self.plans = list_power_plans();
                    }
                });
            });
            ui.add_space(4.0);

            let plans_copy = self.plans.clone();
            let mut activate: Option<(String, String)> = None;

            for p in &plans_copy {
                let (desc, tag) = plan_description(&p.name);
                let tag_col = match tag {
                    "ECO" | "BEST" => COLOR_ECO,
                    "GAMING" => COLOR_BALANCED,
                    "AVOID" => COLOR_DANGER,
                    _ => COLOR_PERF,
                };
                Frame::new()
                    .fill(if p.active {
                        tag_col.gamma_multiply(0.12)
                    } else {
                        BG_ELEVATED
                    })
                    .stroke(Stroke::new(
                        if p.active { 1.2_f32 } else { 0.8_f32 },
                        if p.active { tag_col } else { BORDER_SUBTLE },
                    ))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            badge(ui, tag, tag_col);
                            ui.label(
                                RichText::new(&p.name)
                                    .size(11.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if p.active {
                                    ui.label(
                                        RichText::new("Active ★")
                                            .size(10.5)
                                            .strong()
                                            .color(tag_col),
                                    );
                                } else if ui.small_button("Use").clicked() {
                                    activate = Some((p.guid.clone(), p.name.clone()));
                                }
                            });
                        });
                        ui.label(RichText::new(desc).size(10.0).color(TEXT_MUTED));
                    });
                ui.add_space(4.0);
            }

            if let Some((guid, name)) = activate {
                match set_active_plan(&guid) {
                    Ok(()) => {
                        self.plans = list_power_plans();
                        self.set_status(format!("Activated power plan: {name}"), false);
                    }
                    Err(e) => self.set_status(format!("Failed to switch plan: {e}"), true),
                }
            }
        });
    }

    fn draw_rates_tab(
        &mut self,
        ui: &mut egui::Ui,
        today: &crate::history::DailyEntry,
        month: (f64, f64, f64),
    ) {
        card(ui, |ui| {
            ui.label(
                RichText::new("Electricity Tariff & Currency")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Currency").size(11.5).color(TEXT_MUTED));
                for (sym, code) in [("₹", "INR"), ("$", "USD"), ("€", "EUR"), ("£", "GBP")] {
                    let sel = self.config.tariff.currency_code == code;
                    if ui.selectable_label(sel, format!("{sym} {code}")).clicked() {
                        self.config.tariff.currency_symbol = sym.to_string();
                        self.config.tariff.currency_code = code.to_string();
                        changed = true;
                    }
                }
            });

            ui.horizontal(|ui| {
                ui.label(RichText::new("Rate Mode").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .selectable_value(&mut self.config.tariff.mode, RateMode::Flat, "Flat Rate")
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut self.config.tariff.mode,
                        RateMode::TieredSlabs,
                        "Tiered Slabs",
                    )
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut self.config.tariff.mode,
                        RateMode::TimeOfUse,
                        "Peak / Off-Peak",
                    )
                    .changed();
            });

            let sym = self.config.tariff.currency_symbol.clone();
            match self.config.tariff.mode {
                RateMode::TieredSlabs => {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Progressive tiered consumption slabs (enter your local utility's rates)",
                        )
                        .size(10.5)
                        .color(COLOR_ECO),
                    );
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Home usage (u/mo)").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut self.config.tariff.tiered.household_monthly_kwh,
                                    10.0..=1000.0,
                                )
                                .suffix(" kWh"),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Fixed tier").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .selectable_value(
                                &mut self.config.tariff.tiered.three_phase,
                                false,
                                "Standard",
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(
                                    &mut self.config.tariff.tiered.single_phase_fixed,
                                )
                                .speed(1.0)
                                .range(0.0..=5000.0)
                                .prefix(sym.clone()),
                            )
                            .changed();
                        changed |= ui
                            .selectable_value(
                                &mut self.config.tariff.tiered.three_phase,
                                true,
                                "3-Phase",
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(
                                    &mut self.config.tariff.tiered.three_phase_fixed,
                                )
                                .speed(1.0)
                                .range(0.0..=5000.0)
                                .prefix(sym.clone()),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Delivery").size(11.0).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.tiered.wheeling_per_kwh)
                                    .speed(0.05)
                                    .range(0.0..=50.0)
                                    .prefix(format!("{sym} ")),
                            )
                            .changed();
                        ui.label(RichText::new("Surcharge").size(11.0).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.tiered.fac_per_kwh)
                                    .speed(0.05)
                                    .range(-5.0..=50.0)
                                    .prefix(format!("{sym} ")),
                            )
                            .changed();
                        ui.label(RichText::new("Tax").size(11.0).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.tiered.duty_pct)
                                    .speed(0.5)
                                    .range(0.0..=40.0)
                                    .suffix("%"),
                            )
                            .changed();
                    });

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Cycle day").size(11.0).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.tiered.billing_cycle_day)
                                    .range(1..=28)
                                    .prefix("Day "),
                            )
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut self.config.tariff.tiered.slab_alert_enabled,
                                "Slab alert within",
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(
                                    &mut self.config.tariff.tiered.slab_alert_margin_kwh,
                                )
                                .range(5.0..=50.0)
                                .suffix(" u"),
                            )
                            .changed();
                    });

                    ui.add_space(4.0);
                    let slab_labels = ["0–100 u", "101–300 u", "301–500 u", ">500 u"];
                    ui.horizontal_wrapped(|ui| {
                        for (i, slab) in self.config.tariff.tiered.slabs.iter_mut().enumerate() {
                            let lbl = slab_labels.get(i).copied().unwrap_or("Slab");
                            ui.label(RichText::new(lbl).size(10.5).color(TEXT_MUTED));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut slab.rate_per_kwh)
                                        .speed(0.01)
                                        .range(0.0..=100.0)
                                        .prefix(sym.clone()),
                                )
                                .changed();
                        }
                    });

                    let eff_rate = self
                        .config
                        .tariff
                        .tiered
                        .marginal_effective_rate(self.config.tariff.tiered.household_monthly_kwh);
                    let (energy, wh_fac, fixed, duty, total) = self
                        .config
                        .tariff
                        .tiered
                        .estimate_bill(self.config.tariff.tiered.household_monthly_kwh);
                    ui.add_space(4.0);
                    Frame::new()
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Effective marginal PC rate: {sym}{eff_rate:.2}/kWh (slab {})",
                                    self.config.tariff.tiered.active_slab_label(
                                        self.config.tariff.tiered.household_monthly_kwh
                                    )
                                ))
                                .size(11.0)
                                .strong()
                                .color(COLOR_BALANCED),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "Est. bill ({:.0} u): {sym}{total:.2} [Energy {sym}{energy:.2} + Delivery/Surch. {sym}{wh_fac:.2} + Fixed {sym}{fixed:.2} + Tax {sym}{duty:.2}]",
                                    self.config.tariff.tiered.household_monthly_kwh
                                ))
                                .size(10.0)
                                .color(TEXT_MUTED),
                            );
                        });
                }
                RateMode::Flat => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Rate per kWh").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.flat_rate)
                                    .speed(0.1)
                                    .range(0.0..=200.0)
                                    .prefix(format!("{sym} "))
                                    .suffix(" /kWh"),
                            )
                            .changed();
                    });
                }
                RateMode::TimeOfUse => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Off-peak").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.off_peak_rate)
                                    .speed(0.1)
                                    .range(0.0..=200.0)
                                    .prefix(format!("{sym} ")),
                            )
                            .changed();
                        ui.label(RichText::new("Peak").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.peak_rate)
                                    .speed(0.1)
                                    .range(0.0..=200.0)
                                    .prefix(format!("{sym} ")),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Peak hours").size(11.5).color(TEXT_MUTED));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.peak_start_hour)
                                    .range(0..=23)
                                    .suffix(":00"),
                            )
                            .changed();
                        ui.label("to");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.config.tariff.peak_end_hour)
                                    .range(0..=23)
                                    .suffix(":00"),
                            )
                            .changed();
                    });
                }
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new("Monthly budget").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.config.tariff.monthly_budget)
                            .speed(10.0)
                            .range(0.0..=100_000.0)
                            .prefix(format!("{sym} ")),
                    )
                    .changed();
                if self.config.tariff.mode != RateMode::TieredSlabs {
                    ui.label(RichText::new("Fixed charge").size(11.5).color(TEXT_MUTED));
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut self.config.tariff.fixed_monthly_charge)
                                .speed(5.0)
                                .range(0.0..=10_000.0)
                                .prefix(format!("{sym} ")),
                        )
                        .changed();
                }
            });

            if changed {
                self.save_and_notify_daemon();
            }
        });

        ui.add_space(8.0);

        let recent = self.history.recent_days(14);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Daily Energy Cost (Last 14 Days)")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Month: {:.2} kWh ({})",
                            month.0,
                            self.config.tariff.format_money_2dp(month.1)
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                });
            });
            ui.add_space(6.0);
            draw_daily_bars(ui, &recent, &self.config.tariff.currency_symbol);
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Today: {:.3} kWh · Avg {:.1} W · Peak {:.1} W · {:.1} min active",
                    today.wall_kwh(),
                    today.avg_wall_w(),
                    today.peak_wall_w,
                    today.active_seconds / 60.0
                ))
                .size(10.5)
                .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Export CSV").clicked() {
                    match self.history.export_csv() {
                        Ok(p) => self.set_status(format!("Exported to {}", p.display()), false),
                        Err(e) => self.set_status(e, true),
                    }
                }
                if ui.button("HTML Report").clicked() {
                    match self
                        .history
                        .export_html(&self.config.tariff, self.config.baseline_extra_w)
                    {
                        Ok(p) => {
                            let _ = Command::new("cmd")
                                .args(["/c", "start", "", &p.display().to_string()])
                                .creation_flags(CREATE_NO_WINDOW)
                                .spawn();
                            self.set_status(format!("Opened report: {}", p.display()), false);
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
                if ui.button("Reset History").clicked() {
                    self.history.clear();
                    let _ = self.history.save();
                    self.set_status("Energy history cleared", false);
                }
            });
        });
    }

    fn draw_settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.label(
                RichText::new("Windows & Taskbar Tray")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            let mut startup_on = self.config.start_with_windows;
            if ui
                .checkbox(
                    &mut startup_on,
                    "Start WattWatch automatically with Windows (HKCU Run, no admin)",
                )
                .changed()
            {
                self.toggle_startup(startup_on);
            }

            ui.horizontal(|ui| {
                let lbl = if self.elevated_task_installed {
                    "Remove Elevated Startup Task"
                } else {
                    "Install Elevated Task (Silent GPU Limit)"
                };
                if ui
                    .small_button(lbl)
                    .on_hover_text(
                        "Uses Task Scheduler (RL HIGHEST) so RTX 3060 watt limits switch silently without UAC",
                    )
                    .clicked()
                {
                    let target = !self.elevated_task_installed;
                    match startup::set_elevated_task(target) {
                        Ok(msg) => {
                            self.elevated_task_installed = target;
                            self.config.start_with_windows =
                                startup::is_enabled() || self.elevated_task_installed;
                            self.save_and_notify_daemon();
                            self.set_status(msg, false);
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
                if self.elevated_task_installed {
                    badge(ui, "ELEVATED", COLOR_ECO);
                }
            });

            let mut changed = false;
            changed |= ui
                .checkbox(&mut self.config.anchor_to_tray, "Anchor popup above taskbar corner")
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.config.auto_close_on_blur,
                    "Auto-close popup when clicking outside",
                )
                .changed();
            let mut on_top = self.config.keep_window_on_top;
            if ui
                .checkbox(&mut on_top, "Keep popup window always on top")
                .changed()
            {
                self.config.keep_window_on_top = on_top;
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
                changed = true;
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new("Tray Icon Style").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .selectable_value(
                        &mut self.config.tray_icon_style,
                        TrayIconStyle::WattsBadge,
                        "Live Watts Badge",
                    )
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut self.config.tray_icon_style,
                        TrayIconStyle::LoadRing,
                        "Power Load Ring",
                    )
                    .changed();
            });

            if changed {
                self.save_and_notify_daemon();
            }
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            ui.label(
                RichText::new("Power Calibration (Wall-Socket Estimate)")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(
                    "Wall W = (CPU + GPU + Base System Overhead) ÷ PSU Efficiency.",
                )
                .size(10.5)
                .color(TEXT_MUTED),
            );
            ui.add_space(6.0);
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Base Overhead (W)").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut self.config.base_overhead_w, 5.0..=150.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("PSU Efficiency (%)").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut self.config.psu_efficiency_pct, 70.0..=96.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("CPU Fallback TDP (W)").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut self.config.cpu_fallback_tdp_w, 15.0..=250.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Polling Interval (ms)").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut self.config.poll_interval_ms, 500..=3000))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Savings baseline (+W)").size(11.5).color(TEXT_MUTED));
                changed |= ui
                    .add(egui::Slider::new(&mut self.config.baseline_extra_w, 0.0..=60.0))
                    .on_hover_text("Extra watts assumed if permanently left on High Perf / ANCEL")
                    .changed();
            });
            if changed {
                self.save_and_notify_daemon();
            }

            ui.add_space(6.0);
            ui.label(
                RichText::new("Smart-Plug Auto-Calibration (Optional)")
                    .size(11.5)
                    .strong()
                    .color(COLOR_BALANCED),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Idle Plug W").size(10.5).color(TEXT_MUTED));
                ui.add(egui::DragValue::new(&mut self.plug_idle_w).range(10.0..=400.0));
                ui.label(RichText::new("CPU+GPU W").size(10.5).color(TEXT_MUTED));
                ui.add(egui::DragValue::new(&mut self.plug_idle_dc_w).range(1.0..=300.0));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Load Plug W").size(10.5).color(TEXT_MUTED));
                ui.add(egui::DragValue::new(&mut self.plug_load_w).range(30.0..=1000.0));
                ui.label(RichText::new("CPU+GPU W").size(10.5).color(TEXT_MUTED));
                ui.add(egui::DragValue::new(&mut self.plug_load_dc_w).range(10.0..=800.0));
            });
            if ui.small_button("Solve Overhead & PSU %").clicked() {
                let d_wall = self.plug_load_w - self.plug_idle_w;
                let d_dc = self.plug_load_dc_w - self.plug_idle_dc_w;
                if d_wall > 5.0 && d_dc > 5.0 {
                    let eff = (d_dc / d_wall).clamp(0.70, 0.96);
                    let overhead = (self.plug_idle_w * eff - self.plug_idle_dc_w).clamp(5.0, 150.0);
                    self.config.psu_efficiency_pct = eff * 100.0;
                    self.config.base_overhead_w = overhead;
                    self.save_and_notify_daemon();
                    self.set_status(
                        format!(
                            "Calibrated! Base Overhead = {overhead:.1} W, PSU Eff = {:.1}%",
                            eff * 100.0
                        ),
                        false,
                    );
                } else {
                    self.set_status("Load reading must be higher than Idle reading", true);
                }
            }
        });

        ui.add_space(8.0);

        card(ui, |ui| {
            let dir = app_data_dir();
            ui.label(
                RichText::new(format!("Data folder: {}", dir.display()))
                    .size(10.5)
                    .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Open Data Folder").clicked() {
                    let _ = Command::new("explorer")
                        .arg(dir)
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn();
                }
                if ui.button("Close UI (Free RAM)").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                if ui
                    .button(RichText::new("Quit Daemon").color(COLOR_DANGER))
                    .clicked()
                {
                    send_command(&DaemonCommand::Quit);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            });
        });
    }
}

fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(11))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

fn stat_tile(ui: &mut egui::Ui, title: &str, value: &str, sub: &str, accent: Color32) {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(9, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(10.0).strong().color(accent));
            ui.label(RichText::new(value).size(16.5).strong().color(TEXT_PRIMARY));
            ui.label(RichText::new(sub).size(10.0).color(TEXT_MUTED));
        });
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.16))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.65)))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.0).strong().color(color));
        });
}

fn mode_color(mode: OptimizationMode) -> Color32 {
    match mode {
        OptimizationMode::Eco => COLOR_ECO,
        OptimizationMode::Balanced => COLOR_BALANCED,
        OptimizationMode::Performance => COLOR_PERF,
        OptimizationMode::Custom => COLOR_CUSTOM,
    }
}

fn draw_stacked_bar(ui: &mut egui::Ui, segments: &[(&str, f64, Color32)], total: f64) {
    let desired = Vec2::new(ui.available_width(), 16.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(5), BG_ELEVATED);

    let mut x = rect.left();
    for &(_name, w, col) in segments {
        if w <= 0.05 {
            continue;
        }
        let seg_w = ((w / total) as f32 * rect.width()).max(2.0);
        let seg_rect = Rect::from_min_max(
            Pos2::new(x, rect.top()),
            Pos2::new((x + seg_w).min(rect.right()), rect.bottom()),
        );
        ui.painter().rect_filled(seg_rect, CornerRadius::same(3), col);
        x += seg_w;
    }
}

fn draw_sparkline(
    ui: &mut egui::Ui,
    wall: &VecDeque<f32>,
    cpu: &VecDeque<f32>,
    gpu: &VecDeque<f32>,
    height: f32,
) {
    let desired = Vec2::new(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), BG_ELEVATED);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        StrokeKind::Inside,
    );

    for i in 1..4 {
        let y = rect.top() + rect.height() * (i as f32 / 4.0);
        painter.line_segment(
            [Pos2::new(rect.left() + 2.0, y), Pos2::new(rect.right() - 2.0, y)],
            Stroke::new(0.6_f32, Color32::from_rgb(34, 42, 58)),
        );
    }

    if wall.len() < 2 {
        return;
    }

    let max_val = wall.iter().copied().fold(80.0f32, f32::max) * 1.12;
    let draw_series = |data: &VecDeque<f32>, color: Color32, width: f32| {
        if data.len() < 2 {
            return;
        }
        let n = data.len() as f32;
        let pts: Vec<Pos2> = data
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let x = rect.left() + 4.0 + (i as f32 / (n - 1.0)) * (rect.width() - 8.0);
                let frac = (v / max_val).clamp(0.0, 1.0);
                let y = rect.bottom() - 4.0 - frac * (rect.height() - 10.0);
                Pos2::new(x, y)
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
    };

    draw_series(cpu, COLOR_BALANCED.gamma_multiply(0.9), 1.3);
    draw_series(gpu, COLOR_PERF.gamma_multiply(0.9), 1.3);
    draw_series(wall, COLOR_ECO, 2.0);
}

fn draw_daily_bars(ui: &mut egui::Ui, days: &[(String, crate::history::DailyEntry)], sym: &str) {
    let desired = Vec2::new(ui.available_width(), 96.0);
    let (rect, _resp) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), BG_ELEVATED);

    if days.is_empty() {
        return;
    }
    let max_cost = days.iter().map(|(_, e)| e.cost).fold(0.5f64, f64::max);
    let count = days.len() as f32;
    let pad = 8.0;
    let inner_w = rect.width() - pad * 2.0;
    let slot_w = inner_w / count;
    let bar_w = (slot_w * 0.62).max(6.0);

    for (i, (date, entry)) in days.iter().enumerate() {
        let cx = rect.left() + pad + (i as f32 + 0.5) * slot_w;
        let frac = (entry.cost / max_cost).clamp(0.0, 1.0) as f32;
        let bar_h = (rect.height() - 26.0) * frac;
        let is_today = i + 1 == days.len();
        let bar_rect = Rect::from_min_max(
            Pos2::new(
                cx - bar_w * 0.5,
                rect.bottom() - 18.0 - bar_h.max(if entry.cost > 0.0 { 3.0 } else { 1.5 }),
            ),
            Pos2::new(cx + bar_w * 0.5, rect.bottom() - 18.0),
        );
        let col = if is_today {
            COLOR_ECO
        } else {
            COLOR_BALANCED.gamma_multiply(0.8)
        };
        painter.rect_filled(bar_rect, CornerRadius::same(3), col);

        let short_day = date.get(8..10).unwrap_or(date);
        painter.text(
            Pos2::new(cx, rect.bottom() - 9.0),
            egui::Align2::CENTER_CENTER,
            short_day,
            egui::FontId::proportional(9.5),
            if is_today { TEXT_PRIMARY } else { TEXT_MUTED },
        );

        let hover_rect = Rect::from_min_max(
            Pos2::new(cx - slot_w * 0.5, rect.top()),
            Pos2::new(cx + slot_w * 0.5, rect.bottom()),
        );
        let r = ui.interact(hover_rect, ui.id().with(("bar", i)), Sense::hover());
        r.on_hover_text(format!(
            "{date}\n{:.3} kWh · {sym}{:.2}\nAvg {:.1} W · Peak {:.1} W",
            entry.wall_kwh(),
            entry.cost,
            entry.avg_wall_w(),
            entry.peak_wall_w
        ));
    }
}

fn days_in_current_month() -> u32 {
    let now = Local::now();
    let (y, m) = (now.year(), now.month());
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let first_this = chrono::NaiveDate::from_ymd_opt(y, m, 1).unwrap();
    let first_next = chrono::NaiveDate::from_ymd_opt(ny, nm, 1).unwrap();
    (first_next - first_this).num_days().max(28) as u32
}

fn install_fonts_and_theme(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("segoe_ui".to_owned());
    }
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 48, 66);
    visuals.widgets.active.bg_fill = COLOR_BALANCED.gamma_multiply(0.35);
    visuals.selection.bg_fill = COLOR_BALANCED.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0_f32, COLOR_BALANCED);
    ctx.set_visuals(visuals);
}
