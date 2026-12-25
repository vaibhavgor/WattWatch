# WattWatch Architecture

WattWatch is designed for minimal background memory overhead on Windows while still offering a rich dark-mode dashboard when opened.

---

## 1. Two-Process, Single-Binary Design

Running a GPU-accelerated UI (`eframe`/`egui` over `glow`/OpenGL) permanently in the system tray forces the graphics driver (e.g., AMD `atio6axx.dll` ~62 MB or NVIDIA `nvoglv64.dll`) and `uiautomationcore.dll` (~4 MB) to stay mapped in memory even while hidden.

WattWatch solves this with a single executable (`wattwatch.exe`, ~4.4 MB) that operates in two modes:

```text
  wattwatch.exe --tray (Daemon, always on)       wattwatch.exe --ui (On demand)
 ┌───────────────────────────────────────┐      ┌──────────────────────────────────┐
 │ Win32 GetMessageW + SetTimer (150 ms) │      │ eframe / egui (glow + Segoe UI)  │
 │ tray-icon (32x32 dynamic RGBA icon)   │      │ Live, Optimizer, Rates,          │
 │ Telemetry thread:                     │      │ Lazy System Monitor, Settings    │
 │  • PDH RAPL (\Energy Meter\Power)     │      └───────────────┬──────────────────┘
 │  • Dynamic nvml.dll (nvidia-smi fb)   │                      │
 │  • GetSystemTimes + GlobalMemStatusEx │     writes config.json + command.json
 │ 3-State Game/Idle/Work Auto-Switcher  │◄─────────────────────┘
 │ Global Hotkey (Ctrl+Alt+P)            │
 │ Display Hz Switcher + Thermal Alerts  │────► writes live.json (atomic rename)
 └───────────────────────────────────────┘      (exits completely on close -> frees
   ~1.6–2.3 MB Working Set                       100% of OpenGL/UI RAM instantly)
```

### Measured Memory Reduction (Ryzen 7 9700X + Radeon iGPU + RTX 3060)
| Design | Working Set (Tray) | Private Commit (Tray) |
|---|---:|---:|
| Single-process `eframe` hidden in tray | 152.39 MB | 120.11 MB |
| Single-process + `SetProcessWorkingSetSize` | 50.93 MB | 109.70 MB |
| **Win32 Daemon (`--tray`) + On-Demand UI (`--ui`)** | **1.59 – 2.26 MB** | **25.89 – 26.02 MB** |

*(The remaining ~25 MB private commit in daemon mode is primarily `nvml.dll`, kept mapped for zero-spawn real-time GPU wattage, load-based game detection, and thermal alerts.)*

---

## 2. Module Map

| File | Responsibility |
|---|---|
| `src/main.rs` | Single-instance Win32 mutexes (`Local\WattWatch_Daemon_Mutex` & `Local\WattWatch_UI_Mutex`), CLI routing (`--tray` vs `--ui`), taskbar-anchored viewport positioning |
| `src/daemon.rs` | Pure Win32 message loop (`GetMessageW`, `WM_TIMER`, `WM_HOTKEY`), IPC command consumer, auto-switcher runner, refresh-rate switch, thermal & slab alerts |
| `src/app.rs` | On-demand `egui` dashboard (`Live`, `Optimizer`, `Rates`, lazy `System`, `Settings`) with Segoe UI font loading for crisp `₹` glyph rendering |
| `src/ipc.rs` | Atomic JSON snapshot (`live.json.tmp` → `live.json`) and command file (`command.json`: `ReloadConfig`, `SetMode`, `Quit`) |
| `src/config.rs` | Persistent JSON config, generic tiered slab engine, bill estimator, marginal rate & slab warnings, profile defaults |
| `src/history.rs` | Rolling 400-day daily energy/cost log, billing-cycle aggregation, savings estimator, CSV & standalone HTML report generators |
| `src/sensors/cpu_rapl.rs` | Pure Win32 PDH wildcard reader for `\Energy Meter(*)\Power` (milliwatts → watts, package + per-core breakdown) |
| `src/sensors/gpu_nvml.rs` | Dynamic `LoadLibraryA("nvml.dll")` loader with `nvidia-smi` CLI fallback (`CREATE_NO_WINDOW`) |
| `src/sensors/mod.rs` | Background telemetry thread, `GetSystemTimes` CPU usage sampler (replaced `sysinfo` crate), wall-socket calculation, 5-min rolling sparkline ring |
| `src/optimizer.rs` | `powercfg` scheme list/switch, CPU min/max/boost + PCIe ASPM tuning, 3-state game detector (`SHQueryUserNotificationState`, `QueryFullProcessImageNameW`, `GetLastInputInfo`), plan descriptions |
| `src/display.rs` | Pure Win32 `EnumDisplaySettingsW` / `ChangeDisplaySettingsExW` refresh-rate switcher with `CDS_TEST` validation |
| `src/sys_monitor.rs` | Lazy Win32 `CreateToolhelp32Snapshot` + `GetProcessMemoryInfo` process list, disk space (`GetDiskFreeSpaceExW`), power-hog classification, and safe working-set RAM trimmer |
| `src/startup.rs` | Pure Win32 `advapi32.dll` `HKCU\...\Run` toggle + optional `schtasks` elevated `RL HIGHEST` startup task |
| `src/tray.rs` | `tray-icon` wrapper with 32×32 dynamic RGBA bitmap renderer (crisp 3×7 / 4×7 pixel digits for live wattage badge + load ring) |
| `src/win_util.rs` | `FindWindowW`, `ShowWindow`, `SetForegroundWindow`, `SystemParametersInfoW(SPI_GETWORKAREA)`, and `SetProcessWorkingSetSize` helpers |

---

## 3. Zero-Driver & Safety Principles

- **No kernel drivers:** Uses documented Windows PDH, NVML, Win32, and `powercfg` APIs only—safe with anti-cheat software and Windows security features.
- **No console flashes:** All child processes (`powercfg`, `nvidia-smi`, `schtasks`, `explorer`) use `CREATE_NO_WINDOW` (`0x0800_0000`).
- **Safe RAM trimming:** Calls `SetProcessWorkingSetSize(h, usize::MAX, usize::MAX)` only on accessible user processes—never terminates processes or touches kernel pools.
- **Backward-compatible config:** New fields use `#[serde(default)]` so upgrades preserve existing tariff, history, and profile preferences.
