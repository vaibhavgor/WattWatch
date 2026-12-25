# Credits & Acknowledgments

WattWatch is built in Rust on top of open-source libraries, documented OS/hardware APIs, public utility tariff schedules, and community power-tuning research.

---

## Rust Crates (Dependencies)
- **[eframe & egui](https://github.com/emilk/egui)** (by Emil Ernerfeldt & contributors) — Immediate-mode GUI framework powering the on-demand dashboard (`Live`, `Optimizer`, `Rates`, `System`, `Settings`).
- **[tray-icon](https://github.com/tauri-apps/tray-icon)** (by the Tauri Apps team & contributors) — Cross-platform system tray icon & native menu handling.
- **[serde & serde_json](https://github.com/serde-rs/serde)** (by Erick Tryzelaar, David Tolnay & contributors) — Config, history, and IPC JSON serialization.
- **[chrono](https://github.com/chronotope/chrono)** — Local time, billing-cycle date math, and daily log timestamps.
- **[dirs](https://github.com/dirs-dev/dirs-rs)** — Standard Windows `%APPDATA%` directory resolution.

## System & Hardware APIs
- **Microsoft Windows Win32 APIs** — PDH (`pdh.dll`) Energy Meter / RAPL power counters, `user32.dll` (`GetLastInputInfo`, `RegisterHotKey`, `EnumDisplaySettingsW`, `ChangeDisplaySettingsExW`, `SystemParametersInfoW`), `shell32.dll` (`SHQueryUserNotificationState`), `kernel32.dll` (`GetSystemTimes`, `GlobalMemoryStatusEx`, `CreateToolhelp32Snapshot`, `SetProcessWorkingSetSize`), `psapi.dll` (`GetProcessMemoryInfo`), `advapi32.dll` (per-user Run registry), `powercfg`, and Task Scheduler (`schtasks`).
- **NVIDIA Management Library (`nvml.dll`) & `nvidia-smi`** — Direct real-time GPU wattage, temperature, utilization, VRAM, and power-limit queries.
- **Microsoft Segoe UI font** — Loaded locally from Windows (`C:\Windows\Fonts\segoeui.ttf`) for native currency glyph support including the Indian Rupee (`₹`, U+20B9).

## Power Plan Community Research & References
Special thanks to the Windows & AMD Ryzen optimization community whose published research and power plans informed WattWatch's built-in descriptions and profiles:
- **AMD** — Official Ryzen (Zen 3 / Zen 4 / Zen 5) Windows **Balanced** & CPPC2 scheduling recommendations.
- **EXMTWEAKS** — *EXM Free Power Plan V6* (dynamic `CPU_MIN`, unparked cores, low latency).
- **Nexus LiteOS** — *Nexus LiteOS Powerplan* (gaming-oriented dynamic `CPU_MIN` + aggressive boost).
- **SapphireOS** — *Sapphire* power plan (gaming-oriented tuning).
- **Ancel (`ancel1x`)** — *Ancels Power Plan* / *Ancels-Performance-Batch* reference.
- **Lawliet – Tweak Zone**, **AtlasOS**, **Bitsum**, **FrameSyncLabs**, **Calypto**, **Adamx**, and **Chris Titus Tech** — Community benchmarking and power-plan comparisons referenced when crafting Ryzen 7 9700X recommendations and power-saving tradeoffs.

*(No third-party `.pow` files are bundled or redistributed inside this repository.)*
