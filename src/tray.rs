use crate::config::{OptimizationMode, TrayIconStyle};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    HideWindow,
    SetMode(OptimizationMode),
    OptimizeRam,
    ToggleAutoOpt,
    ToggleStartup,
    Exit,
}

pub struct TrayHandle {
    tray: TrayIcon,
    id_show: MenuId,
    id_hide: MenuId,
    id_eco: MenuId,
    id_balanced: MenuId,
    id_perf: MenuId,
    id_ram: MenuId,
    id_auto: MenuId,
    id_startup: MenuId,
    id_exit: MenuId,
    pending_actions: Arc<Mutex<VecDeque<TrayAction>>>,
    item_eco: CheckMenuItem,
    item_balanced: CheckMenuItem,
    item_perf: CheckMenuItem,
    item_auto: CheckMenuItem,
    item_startup: CheckMenuItem,
    last_watts_rendered: i32,
    last_mode_rendered: OptimizationMode,
    last_style: TrayIconStyle,
}

impl TrayHandle {
    pub fn new_daemon(
        initial_mode: OptimizationMode,
        auto_opt: bool,
        startup_enabled: bool,
        style: TrayIconStyle,
    ) -> Result<Self, String> {
        let menu = Menu::new();
        let show = MenuItem::new("Open WattWatch", true, None);
        let hide = MenuItem::new("Hide Window", true, None);
        let eco = CheckMenuItem::new(
            "Mode: Eco (Low Power)",
            true,
            initial_mode == OptimizationMode::Eco,
            None,
        );
        let balanced = CheckMenuItem::new(
            "Mode: Balanced",
            true,
            initial_mode == OptimizationMode::Balanced,
            None,
        );
        let perf = CheckMenuItem::new(
            "Mode: Performance",
            true,
            initial_mode == OptimizationMode::Performance,
            None,
        );
        let ram_opt = MenuItem::new("Optimize RAM Now", true, None);
        let auto = CheckMenuItem::new("Auto-Optimizer", true, auto_opt, None);
        let startup = CheckMenuItem::new("Start with Windows", true, startup_enabled, None);
        let exit = MenuItem::new("Quit WattWatch", true, None);

        let _ = menu.append(&show);
        let _ = menu.append(&hide);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&eco);
        let _ = menu.append(&balanced);
        let _ = menu.append(&perf);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&ram_opt);
        let _ = menu.append(&auto);
        let _ = menu.append(&startup);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&exit);

        let icon = render_tray_icon(0, initial_mode, style)?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("WattWatch — Starting...")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Failed to create tray icon: {e}"))?;

        Ok(Self {
            tray,
            id_show: show.id().clone(),
            id_hide: hide.id().clone(),
            id_eco: eco.id().clone(),
            id_balanced: balanced.id().clone(),
            id_perf: perf.id().clone(),
            id_ram: ram_opt.id().clone(),
            id_auto: auto.id().clone(),
            id_startup: startup.id().clone(),
            id_exit: exit.id().clone(),
            pending_actions: Arc::new(Mutex::new(VecDeque::new())),
            item_eco: eco,
            item_balanced: balanced,
            item_perf: perf,
            item_auto: auto,
            item_startup: startup,
            last_watts_rendered: -1,
            last_mode_rendered: initial_mode,
            last_style: style,
        })
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        if let Ok(mut q) = self.pending_actions.lock() {
            if let Some(a) = q.pop_front() {
                return Some(a);
            }
        }
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id;
            if id == self.id_show {
                return Some(TrayAction::ShowWindow);
            } else if id == self.id_hide {
                return Some(TrayAction::HideWindow);
            } else if id == self.id_eco {
                return Some(TrayAction::SetMode(OptimizationMode::Eco));
            } else if id == self.id_balanced {
                return Some(TrayAction::SetMode(OptimizationMode::Balanced));
            } else if id == self.id_perf {
                return Some(TrayAction::SetMode(OptimizationMode::Performance));
            } else if id == self.id_ram {
                return Some(TrayAction::OptimizeRam);
            } else if id == self.id_auto {
                return Some(TrayAction::ToggleAutoOpt);
            } else if id == self.id_startup {
                return Some(TrayAction::ToggleStartup);
            } else if id == self.id_exit {
                return Some(TrayAction::Exit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                return Some(TrayAction::ShowWindow);
            }
        }
        None
    }

    pub fn sync_menu(&self, mode: OptimizationMode, auto_opt: bool, startup_enabled: bool) {
        self.item_eco.set_checked(mode == OptimizationMode::Eco);
        self.item_balanced
            .set_checked(mode == OptimizationMode::Balanced);
        self.item_perf
            .set_checked(mode == OptimizationMode::Performance);
        self.item_auto.set_checked(auto_opt);
        self.item_startup.set_checked(startup_enabled);
    }

    pub fn update_live(
        &mut self,
        wall_watts: f64,
        cost_per_hour_str: &str,
        today_cost_str: &str,
        mode: OptimizationMode,
        style: TrayIconStyle,
    ) {
        let tooltip = format!(
            "WattWatch: {:.0} W | {}/hr | Today: {} | {}",
            wall_watts,
            cost_per_hour_str,
            today_cost_str,
            mode.label()
        );
        let _ = self.tray.set_tooltip(Some(tooltip));

        let rounded_w = wall_watts.round().clamp(0.0, 999.0) as i32;
        if rounded_w != self.last_watts_rendered
            || mode != self.last_mode_rendered
            || style != self.last_style
        {
            if let Ok(icon) = render_tray_icon(rounded_w, mode, style) {
                let _ = self.tray.set_icon(Some(icon));
                self.last_watts_rendered = rounded_w;
                self.last_mode_rendered = mode;
                self.last_style = style;
            }
        }
    }
}

fn mode_accent(mode: OptimizationMode, watts: i32) -> [u8; 3] {
    if watts >= 260 {
        return [245, 92, 92]; // High draw red
    }
    match mode {
        OptimizationMode::Eco => [52, 211, 153],         // Emerald
        OptimizationMode::Balanced => [96, 165, 250],    // Sky blue
        OptimizationMode::Performance => [251, 146, 60], // Amber/orange
        OptimizationMode::Custom => [192, 132, 252],     // Violet
    }
}

fn render_tray_icon(watts: i32, mode: OptimizationMode, style: TrayIconStyle) -> Result<Icon, String> {
    let accent = mode_accent(mode, watts);
    match style {
        TrayIconStyle::WattsBadge => render_watts_badge(watts, accent),
        TrayIconStyle::LoadRing => render_load_ring(watts, accent),
    }
}

fn render_load_ring(watts: i32, accent: [u8; 3]) -> Result<Icon, String> {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let center = (size as f32 - 1.0) * 0.5;
    let fill_frac = (watts as f32 / 300.0).clamp(0.08, 1.0);

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * size + x) * 4;

            if dist <= 15.0 {
                // Angle starting at 12 o'clock clockwise in [0, 1)
                let mut angle = dy.atan2(dx) + std::f32::consts::FRAC_PI_2;
                if angle < 0.0 {
                    angle += std::f32::consts::TAU;
                }
                let frac = angle / std::f32::consts::TAU;

                if dist >= 10.2 && dist <= 14.3 {
                    if frac <= fill_frac {
                        rgba[idx] = accent[0];
                        rgba[idx + 1] = accent[1];
                        rgba[idx + 2] = accent[2];
                        rgba[idx + 3] = 255;
                    } else {
                        rgba[idx] = 48;
                        rgba[idx + 1] = 56;
                        rgba[idx + 2] = 74;
                        rgba[idx + 3] = 255;
                    }
                } else {
                    rgba[idx] = 18;
                    rgba[idx + 1] = 22;
                    rgba[idx + 2] = 32;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    // Small lightning bolt center glyph
    let bolt: &[(usize, usize)] = &[
        (17, 9), (16, 10), (15, 11), (14, 12), (13, 13), (12, 14),
        (13, 14), (14, 14), (15, 14), (16, 14), (17, 14), (18, 14), (19, 14),
        (18, 15), (17, 16), (16, 17), (15, 18), (14, 19), (13, 20),
        (16, 11), (15, 12), (14, 13), (17, 15), (16, 16), (15, 17), (14, 18),
    ];
    for &(bx, by) in bolt {
        for oy in 0..2 {
            for ox in 0..2 {
                let px = bx + ox;
                let py = by + oy;
                if px < size && py < size {
                    let idx = (py * size + px) * 4;
                    rgba[idx] = accent[0].saturating_add(40);
                    rgba[idx + 1] = accent[1].saturating_add(40);
                    rgba[idx + 2] = accent[2].saturating_add(40);
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    Icon::from_rgba(rgba, size as u32, size as u32)
        .map_err(|e| format!("Failed to create ring icon: {e}"))
}

fn render_watts_badge(watts: i32, accent: [u8; 3]) -> Result<Icon, String> {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];

    // Dark rounded square with crisp colored border
    for y in 0..size {
        for x in 0..size {
            let corner = (x < 3 && y < 3)
                || (x > size - 4 && y < 3)
                || (x < 3 && y > size - 4)
                || (x > size - 4 && y > size - 4);
            let idx = (y * size + x) * 4;
            if corner {
                continue;
            }
            let border = x <= 1 || x >= size - 2 || y <= 1 || y >= size - 2;
            if border {
                rgba[idx] = accent[0];
                rgba[idx + 1] = accent[1];
                rgba[idx + 2] = accent[2];
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 16;
                rgba[idx + 1] = 20;
                rgba[idx + 2] = 30;
                rgba[idx + 3] = 255;
            }
        }
    }

    let text = if watts <= 0 {
        "--".to_string()
    } else if watts > 999 {
        "999".to_string()
    } else {
        watts.to_string()
    };

    // Scale 2px wide for 1-2 digits, 1-2px compact for 3 digits
    let (scale, gap) = if text.len() <= 2 { (2usize, 2usize) } else { (2usize, 1usize) };
    let char_w = if text.len() <= 2 { 4 } else { 3 };
    let total_w = text.len() * char_w * scale + (text.len().saturating_sub(1)) * gap;
    let start_x = size.saturating_sub(total_w) / 2;
    let start_y = 6usize;

    for (i, ch) in text.chars().enumerate() {
        let glyph = glyph_3x5_or_4x6(ch, char_w == 3);
        let ox = start_x + i * (char_w * scale + gap);
        for (gy, row) in glyph.iter().enumerate() {
            for (gx, &on) in row.iter().enumerate() {
                if on != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = ox + gx * scale + sx;
                            let py = start_y + gy * scale + sy;
                            if px < size && py < size {
                                let idx = (py * size + px) * 4;
                                rgba[idx] = 248;
                                rgba[idx + 1] = 250;
                                rgba[idx + 2] = 252;
                                rgba[idx + 3] = 255;
                            }
                        }
                    }
                }
            }
        }
    }

    // Accent bar at bottom showing relative load (0..300W)
    let bar_max = 26usize;
    let bar_w = ((watts.max(0) as f32 / 300.0).clamp(0.08, 1.0) * bar_max as f32).round() as usize;
    for y in 25..28 {
        for x in 3..(3 + bar_max) {
            let idx = (y * size + x) * 4;
            if x < 3 + bar_w {
                rgba[idx] = accent[0];
                rgba[idx + 1] = accent[1];
                rgba[idx + 2] = accent[2];
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 36;
                rgba[idx + 1] = 43;
                rgba[idx + 2] = 58;
                rgba[idx + 3] = 255;
            }
        }
    }

    Icon::from_rgba(rgba, size as u32, size as u32)
        .map_err(|e| format!("Failed to create badge icon: {e}"))
}

fn glyph_3x5_or_4x6(ch: char, compact: bool) -> Vec<Vec<u8>> {
    if compact {
        // 3x7 compact crisp digits for 3-digit wattage (e.g. "145")
        let rows: [[u8; 3]; 7] = match ch {
            '0' => [[1,1,1],[1,0,1],[1,0,1],[1,0,1],[1,0,1],[1,0,1],[1,1,1]],
            '1' => [[0,1,0],[1,1,0],[0,1,0],[0,1,0],[0,1,0],[0,1,0],[1,1,1]],
            '2' => [[1,1,1],[0,0,1],[0,0,1],[1,1,1],[1,0,0],[1,0,0],[1,1,1]],
            '3' => [[1,1,1],[0,0,1],[0,0,1],[1,1,1],[0,0,1],[0,0,1],[1,1,1]],
            '4' => [[1,0,1],[1,0,1],[1,0,1],[1,1,1],[0,0,1],[0,0,1],[0,0,1]],
            '5' => [[1,1,1],[1,0,0],[1,0,0],[1,1,1],[0,0,1],[0,0,1],[1,1,1]],
            '6' => [[1,1,1],[1,0,0],[1,0,0],[1,1,1],[1,0,1],[1,0,1],[1,1,1]],
            '7' => [[1,1,1],[0,0,1],[0,0,1],[0,1,0],[0,1,0],[0,1,0],[0,1,0]],
            '8' => [[1,1,1],[1,0,1],[1,0,1],[1,1,1],[1,0,1],[1,0,1],[1,1,1]],
            '9' => [[1,1,1],[1,0,1],[1,0,1],[1,1,1],[0,0,1],[0,0,1],[1,1,1]],
            _ =>   [[0,0,0],[0,0,0],[0,0,0],[1,1,1],[0,0,0],[0,0,0],[0,0,0]],
        };
        rows.iter().map(|r| r.to_vec()).collect()
    } else {
        // 4x7 bold digits for 1-2 digit wattage (e.g. "68")
        let rows: [[u8; 4]; 7] = match ch {
            '0' => [[0,1,1,0],[1,0,0,1],[1,0,0,1],[1,0,0,1],[1,0,0,1],[1,0,0,1],[0,1,1,0]],
            '1' => [[0,0,1,0],[0,1,1,0],[1,0,1,0],[0,0,1,0],[0,0,1,0],[0,0,1,0],[1,1,1,1]],
            '2' => [[0,1,1,0],[1,0,0,1],[0,0,0,1],[0,0,1,0],[0,1,0,0],[1,0,0,0],[1,1,1,1]],
            '3' => [[1,1,1,0],[0,0,0,1],[0,0,0,1],[0,1,1,0],[0,0,0,1],[0,0,0,1],[1,1,1,0]],
            '4' => [[0,0,1,0],[0,1,1,0],[1,0,1,0],[1,0,1,0],[1,1,1,1],[0,0,1,0],[0,0,1,0]],
            '5' => [[1,1,1,1],[1,0,0,0],[1,0,0,0],[1,1,1,0],[0,0,0,1],[0,0,0,1],[1,1,1,0]],
            '6' => [[0,1,1,1],[1,0,0,0],[1,0,0,0],[1,1,1,0],[1,0,0,1],[1,0,0,1],[0,1,1,0]],
            '7' => [[1,1,1,1],[0,0,0,1],[0,0,1,0],[0,0,1,0],[0,1,0,0],[0,1,0,0],[0,1,0,0]],
            '8' => [[0,1,1,0],[1,0,0,1],[1,0,0,1],[0,1,1,0],[1,0,0,1],[1,0,0,1],[0,1,1,0]],
            '9' => [[0,1,1,0],[1,0,0,1],[1,0,0,1],[0,1,1,1],[0,0,0,1],[0,0,0,1],[1,1,1,0]],
            _ =>   [[0,0,0,0],[0,0,0,0],[0,0,0,0],[1,1,1,1],[0,0,0,0],[0,0,0,0],[0,0,0,0]],
        };
        rows.iter().map(|r| r.to_vec()).collect()
    }
}
