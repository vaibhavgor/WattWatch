# WattWatch

A lightweight Windows taskbar/system-tray **power draw monitor**, **electricity cost tracker**, **RAM optimizer**, and **smart game/idle/work power switcher** written in Rust.

**Download:** [Latest Release (`wattwatch.exe`, ~4.4 MB)](https://github.com/vaibhavgor/WattWatch/releases/latest) · **Docs:** [User Guide](docs/USER_GUIDE.md) · [Architecture](docs/ARCHITECTURE.md) · [Credits](CREDITS.md)

## Architecture (Ultra-Low RAM)
Single executable (`wattwatch.exe`, ~4.4 MB) with two modes:
- **Tray Daemon (`--tray` / default):** Pure Win32 `GetMessageW` loop + `tray-icon` + PDH RAPL + NVML + `GetSystemTimes` (**~1.6–2.3 MB Working Set RAM**, no OpenGL / `eframe` / `winit`).
- **On-Demand Dashboard (`--ui`):** Opens only when you click the tray icon (anchored cleanly above the bottom-right taskbar corner) and exits completely when closed—immediately freeing all GPU/OpenGL memory.

## Features
- **Real-time Power Monitoring (No Kernel Drivers)**
  - CPU package & per-core power via Windows PDH (`\Energy Meter(RAPL_*)\Power`) with TDP fallback
  - NVIDIA GPU power, limit, temperature, utilization & VRAM via dynamic `nvml.dll` loading (`nvidia-smi` fallback)
  - Wall-socket estimate: `(CPU + GPU + Base System Overhead) ÷ PSU Efficiency`
  - **Smart-Plug Auto-Calibration Solver** (enter 1 idle + 1 load wall reading to solve overhead & PSU %)
- **Electricity Tariffs & Reports**
  - Supports **Flat Rate** (default `$0.15/kWh`), **Progressive Tiered Slabs** (fully configurable consumption slabs, delivery fee, variable surcharge, tax %, fixed charge), and **Peak / Off-Peak Time-of-Use**
  - Selectable currency (`USD`, `INR`, `EUR`, `GBP`) with native `₹` / `€` / `£` rendering
  - Tracks real **marginal cost/kWh**, custom **billing cycle day (1–28)**, **slab-crossing alerts**, and **estimated savings** vs always-on High Performance
  - 400-day persistent history, 14-day bar chart, **CSV export**, and styled dark-mode **HTML report export**
- **3-State Smart Auto-Switcher & Optimizer**
  - **Gaming:** Auto-detects fullscreen D3D/Vulkan/OpenGL (`SHQueryUserNotificationState`), Steam/Epic/Riot/Xbox/GOG/Ubisoft/EA/Battle.net/Rockstar foreground apps, custom `.exe` list, or sustained GPU/CPU load
  - **Idle:** Win32 `GetLastInputInfo` mouse/keyboard timer switches to **Power saver (`Eco`)** after idle timeout (skips during video/downloads)
  - **Active Again:** Instant wake-up back to **Balanced** (AMD Zen 5 recommended)
  - **Per-Game Profiles**, **Global Hotkey (`Ctrl+Alt+P`)**, **Auto Monitor Refresh Rate (`60 Hz` Eco ↔ Max Hz)**, **PCIe ASPM**, CPU min/max/boost tuning, and optional **GPU thermal alerts**
  - One-click switching + descriptions for all installed Windows & custom power plans
- **Lazy System Monitor & RAM Optimizer**
  - **Optimize RAM** (safe Win32 `SetProcessWorkingSetSize` trim) in tray menu, Live tab, and System tab
  - **System tab** is **strictly inactive** when not selected (zero polling/CPU/RAM overhead) — shows top processes, disk usage, **`BG HOG` / `HIGH RAM`** badges, and per-process **Trim**
- **Windows Auto-Start**
  - Non-admin per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` startup toggle (`--tray`)
  - Optional silent **Task Scheduler elevated startup task** (`RL HIGHEST`) for UAC-free NVIDIA GPU power-limit switching

## Build from Source
```powershell
cargo build --release
```
Output: `target\release\wattwatch.exe`

## Documentation & Credits
- [docs/USER_GUIDE.md](docs/USER_GUIDE.md) — Setup, tariffs, auto-switcher, calibration, and troubleshooting
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — Two-process memory design, module map, and Win32 APIs
- [CREDITS.md](CREDITS.md) — Rust crates, hardware/OS APIs, tariff sources, and power-plan community credits

## Data Location
Config, energy history, live IPC snapshot, and exported reports are stored at:
```
%APPDATA%\WattWatch\
```
