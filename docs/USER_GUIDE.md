# WattWatch User Guide

Complete setup and feature guide for **WattWatch** on Windows 10/11 (x64).

---

## 1. Installation & First Launch

1. Download `wattwatch.exe` from the [GitHub Releases](https://github.com/vaibhavgor/WattWatch/releases) page (or build from source with `cargo build --release`).
2. Place `wattwatch.exe` anywhere permanent (e.g. `C:\Tools\WattWatch\wattwatch.exe`).
3. Double-click **`wattwatch.exe`**:
   - Starts the **ultra-low-RAM Win32 tray daemon** (`~2 MB` Working Set).
   - Opens the **dashboard popup** anchored above the bottom-right taskbar corner.
4. Closing the popup (or clicking **Tray**) exits only the UI process to free all OpenGL RAM while the tray daemon continues tracking wattage, cost, and auto-switching modes in the background.

### Command-Line Flags
| Flag | Behavior |
|---|---|
| *(none)* | Starts tray daemon + opens the dashboard window |
| `--tray` / `--minimized` | Starts tray daemon silently (used by Windows autostart) |
| `--ui` | Opens the on-demand dashboard window directly |

---

## 2. Tray Icon & Quick Controls

- **Left-click / Double-click tray icon:** Opens the WattWatch dashboard.
- **Right-click tray icon:**
  - **Open WattWatch** / **Hide Window**
  - **Mode: Eco (Low Power)** / **Balanced** / **Performance**
  - **Optimize RAM Now** — safely trims unused working-set pages from accessible processes
  - **Auto-Optimizer** — toggle automatic Game / Idle / Work switching
  - **Start with Windows** — toggle per-user `HKCU\...\Run` startup entry
  - **Quit WattWatch** — stops both daemon and tracking
- **Global Hotkey:** **`Ctrl + Alt + P`** cycles `Eco → Balanced → Performance` anytime, even fullscreen mid-game *(toggleable in **Optimizer**)*.
- **Tray Icon Styles** (**Settings**):
  - **Live Watts Badge:** Displays live rounded wattage digits + load bar colored by mode (Emerald = Eco, Sky Blue = Balanced, Amber = Performance, Red = ≥260 W).
  - **Power Load Ring:** Circular gauge with lightning glyph.

---

## 3. Electricity Tariffs & Cost Tracking

Open the **Rates** tab to configure your local utility rates:

### Supported Rate Modes
- **Flat Rate** *(default `$0.15/kWh`)* — single rate per kWh (`USD`, `INR`, `EUR`, `GBP`).
- **Tiered Slabs** — fully customizable progressive monthly consumption slabs (`0–100`, `101–300`, `301–500`, `>500 u`), optional **Delivery fee**, **Variable surcharge**, **Tax %**, and **Standard / 3-Phase fixed charges**.
  - Set **Home usage (u/mo)** to calculate the true **marginal cost/kWh** of extra PC draw inside your active slab.
  - Set **Cycle day (1–28)** to match your meter-reading date.
  - Enable **Slab alert** to warn before crossing into the next consumption tier.
- **Peak / Off-Peak (Time-of-Use)** — separate rates and peak hour window (integrates with the Eco-on-peak-tariff rule).

### Reports & Exports
- **Export CSV:** Saves daily energy/cost log to `%APPDATA%\WattWatch\wattwatch-export-*.csv`.
- **HTML Report:** Generates a styled dark-mode summary report (cycle kWh, cost, estimated savings, bill estimate, daily table) and opens it in your browser.

---

## 4. Power & Performance Optimizer

Open the **Optimizer** tab:

### One-Click Profiles
- **Eco:** Lowest idle wattage & cost (`Power saver` plan, CPU `5–65%`, Boost `Disabled`, PCIe ASPM `Max Savings`, GPU target `100 W`).
- **Balanced:** Daily efficiency (`Balanced` plan, CPU `5–100%`, Boost `Efficient Enabled`, PCIe ASPM `Moderate`, GPU target `150 W`).
- **Performance (Gaming):** Maximum headroom with Zen 5 CPPC2 intact (defaults to **`EXM Free Power Plan V6`** if installed, or `Balanced`/`High performance`, PCIe ASPM `Off`, GPU target `170 W`).
- **Custom:** Fully customizable Windows plan, CPU min/max %, boost mode, PCIe ASPM, and GPU limit.

### 3-State Smart Auto-Switcher
| State | Trigger | Action |
|---|---|---|
| **Gaming** | Fullscreen D3D/Vulkan/OpenGL (`SHQueryUserNotificationState`), foreground game in Steam / Epic / Riot / Xbox / GOG / Ubisoft / EA / Battle.net / Rockstar folders, custom `.exe` list, or sustained CPU `≥70%` / GPU `≥45%` load | Switches to your chosen **Gaming Plan** (or matching **Per-Game Profile**) with a 12s alt-tab grace period |
| **Idle** | Win32 `GetLastInputInfo` mouse/keyboard inactivity for `120 s` *(configurable `15–900 s`)* while CPU `≤20%` and GPU `<20%` | Switches to **Eco (`Power saver`)** |
| **Active Again** | Mouse movement / keypress (`<2 s` idle) or exiting a game | Immediately snaps back to **Balanced** |

### Per-Game Profiles
Add specific `.exe` names (e.g. `cs2.exe`, `valorant.exe`) with their own Windows power plan and RTX watt cap.

### Auto Monitor Refresh Rate
Enable **Auto-switch monitor refresh rate** to drop to `60 Hz` during **Eco** and automatically restore your monitor's max supported refresh rate (e.g., `144 Hz` / `165 Hz`) when returning to **Balanced** or **Gaming**.

### GPU Thermal Alerts
Set **GPU alert °C** (default `83°C`; `0` disables). When exceeded, the tray tooltip shows `HOT XX°C` and plays a gentle Windows warning chime (at most once every 5 minutes).

### Note on AMD Ryzen 7000/9000 (Zen 5) Power Plans
- **Windows `Balanced`** is AMD's official recommendation for Zen 5—keeps CPPC2 preferred-core scheduling, deep sleep states, and instant Precision Boost.
- Plans that lock **`PROCTHROTTLEMIN = 100%`** (e.g., `ANCEL`, `Atlas`, `Bitsum`, `Kizzimo`) raise idle power draw and electricity cost with negligible gaming FPS gains on Zen 5.
- Avoid **`powerx.pow`** on AMD CPUs (its own embedded description warns of potential BSODs).

---

## 5. System Monitor & RAM Optimizer

Open the **System** tab:
- **Strictly lazy:** Process enumeration runs **only while the System tab is open**. Switching to any other tab immediately drops the snapshot (`0%` polling overhead, `0` extra RAM).
- **Optimize RAM:** Safely calls Win32 `SetProcessWorkingSetSize` on accessible user processes (never kills apps, no admin needed) and reports the exact count and MB freed.
- **Power-Hog Badges:**
  - `BG HOG` — known background power/CPU consumers (wallpaper engines, RGB/overlay suites).
  - `HIGH RAM` — processes using `≥ 900 MB` working set.
- Click **Trim** on any row to trim a single process.

---

## 6. Power Calibration & Elevated Autostart

### Wall-Socket Formula
```text
Wall W = (CPU W + GPU W + Base System Overhead W) ÷ (PSU Efficiency % / 100)
```
For highest accuracy, use **Settings → Smart-Plug Auto-Calibration**:
1. Measure wall wattage with a smart plug at **Idle** and note WattWatch's `CPU + GPU W`.
2. Repeat under **Load** (e.g. gaming or stress test).
3. Click **Solve Overhead & PSU %** to automatically compute your exact base overhead and PSU efficiency.

### Silent Elevated Startup Task (Optional, for RTX Power-Limit Switching)
Changing NVIDIA GPU power limits (`nvmlDeviceSetPowerManagementLimit` / `nvidia-smi -pl`) requires Administrator privileges.
- Default startup uses non-admin **`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`**.
- To allow automatic GPU watt capping **with zero UAC prompt**, run `wattwatch.exe` as Administrator **once** and click **Settings → Install Elevated Task (Silent GPU Limit)**.

---

## 7. Data Files & Troubleshooting

All user data lives in `%APPDATA%\WattWatch\`:
- `config.json` — tariff, profiles, auto-switcher, and calibration settings
- `history.json` — daily kWh, cost, peak watts, and active seconds (rolling 400 days)
- `live.json` — IPC telemetry snapshot written once per second by the daemon
- `wattwatch-export-*.csv` / `wattwatch-report-*.html` — exported reports

**Common Issues:**
- **CPU power shows `Estimated (TDP)` instead of `RAPL (PDH)`:** Some VMs or older Windows builds don't expose `\Energy Meter(*)\Power`; adjust **CPU Fallback TDP (W)** in **Settings**.
- **GPU power limit button returns permission error:** Run WattWatch as Administrator (or install the elevated startup task).
- **Tray icon hidden in overflow (`^`):** Drag WattWatch onto the taskbar notification area in Windows Settings → Personalization → Taskbar → Other system tray icons.
