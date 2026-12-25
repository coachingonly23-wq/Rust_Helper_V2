# Rust Helper (`FX506HF`)

A lightweight, pure-Rust, zero-runtime-dependency control tool for **ASUS TUF Gaming F15 (`FX506HF` — Intel Core i5-11400H + NVIDIA GeForce RTX 2050 70W)**, inspired by `G-Helper`.

> **Why Pure Rust?**
> Compiles to a single standalone native `x64` executable (`RustHelper.exe`) with static MSVC CRT — no `.NET Desktop Runtime`, no `WebView2`, no background runtime bloat, zero network/telemetry, and minimal idle CPU/RAM usage.

---

## Architecture & Design

- **Design Spec:** [docs/superpowers/specs/2026-12-14-rust-helper-design.md](docs/superpowers/specs/2026-12-14-rust-helper-design.md)
- **Implementation Plan:** [docs/superpowers/plans/2026-12-14-rust-helper.md](docs/superpowers/plans/2026-12-14-rust-helper.md)
- **Dependencies:** Strictly limited to `windows` and `serde_json` (plus dynamic `System32\nvml.dll` loaded only when the RTX 2050 is awake).
- **ACPI Interface:** Uses Windows' signed `\\.\ATKACPI` driver (no custom kernel drivers; BIOS auto fan control preserved; no MUX switch writes).

---

## Key Features & V2 Hardening

- **Performance & Power (`src/features/modes.rs`, `src/ui/power_window.rs`):**
  - `Silent` / `Balanced` / `Turbo` modes with `PowrProf` Windows Power Overlay/Plan and 7-mode i5-11400H CPU Boost tuning
  - RTX 2050 Thermal Target (`75–87°C`), Dynamic Boost (`0–15W`), and D3cold-safe Core Clock Lock
  - Safe `i64`-first clamping (`clamp_cpu_watts`, `clamp_gpu_temp`, `clamp_gpu_boost`) against extreme `config.json` values
- **D3cold-Safe GPU Control (`src/features/gpu.rs`, `src/features/nvidia.rs`):**
  - `Eco` / `Standard` / `Optimized` modes with `DEVPKEY_Device_PowerData` validation (`DEVPROP_TYPE_BINARY` + size check)
  - Auto-syncs `AutoGpuMode` on sleep/resume and skips `TEMP_GPU` reads while the dGPU is asleep/Eco
  - `Stop GPU Apps` reports the exact stopped process count via toast (`HwNotice`)
- **Battery & Display (`src/features/battery.rs`, `src/features/display.rs`, `src/features/clamshell.rs`):**
  - Charge limit (`60–80%` / `100% Once`), cached native battery device handle (`BATTERY_HANDLE_CACHE`), and `"charge"` boot task mode
  - Non-elevated Battery Report opening (`--battery-report-gen` generates as Admin, non-elevated parent opens the browser)
  - Auto `60/144Hz` eDP refresh switching on AC/DC and PDH `\_TZ.THRM` CPU temperature fallback
  - **AC-only Clamshell Mode** with crash (`recover_if_dirty`) and shutdown (`WM_ENDSESSION`) lid-action recovery
- **Keyboard & Input (`src/features/keyboard.rs`, `src/input/mod.rs`, `src/acpi/wmi_events.rs`):**
  - TUF RGB modes, speed, native Direct2D Dark RGB color picker, `0–3` brightness slider, idle timeout, software `FN-Lock`, and `m1`/`fne` keybinds
  - `root\wmi` `AsusAtkWmiEvent` listener thread
- **UI, Overlay & Worker (`src/ui/`, `src/worker.rs`):**
  - Direct2D/DirectWrite Dark/Light popup, Power Tuning, Extra Settings, shared `window_util.rs` helpers, and reusable `ToastHideWorker` `ToastWindow` (joined cleanly on drop; auto-hides even if Windows starves `WM_TIMER`)
  - Background `SensorTicker` thread with shared `SensorSnapshot` (non-blocking UI, zero double polling, 0 wakeups/sec when hidden/paused)
  - Click-through floating HUD (`Ctrl+Shift+O` toggle, `Ctrl+Shift+Drag` move, `Ctrl+Shift+Click` mode, `Ctrl+Shift+Wheel` resize, `Ctrl+Shift+Middle-click` reset) with on-demand `DXGKRNL` ETW FPS counter
  - `HardwareWorker` with generation cancellation and real `HwNotice` error/result toasts
- **Platform & Security (`src/platform/`, `src/config.rs`, `src/log.rs`):**
  - `asInvoker` manifest with `LOAD_LIBRARY_SEARCH_SYSTEM32` DLL hardening
  - Atomic `AppConfig` with symlink/reparse-point checks (reused from `win32::is_reparse_point`) and lenient JSON recovery
  - Startup task (`TASK_RUNLEVEL_HIGHEST`) only enabled when the canonicalized EXE lives inside a protected admin folder (`C:\Program Files\`, `Program Files (x86)`, or `SystemRoot`), with automatic UAC fallback (`--startup-enable` / `--startup-disable`) if an existing Admin task returns `Access is denied`
  - Accurate background `run_elevated_self_wait` + `WM_APP_SVC_DONE` refresh for ASUS service start/stop

---

## Install (Recommended)

Run **`RustHelper-Setup.exe`** from GitHub Releases to install cleanly to **`C:\Program Files\RustHelper\RustHelper.exe`** with:
- Start Menu shortcut & optional Desktop shortcut
- Proper Windows **Settings → Installed apps** Uninstall support (removes startup task on uninstall)
- Elevated post-install launch so ETW FPS counter and Startup toggle work immediately (matches reboot task)

---

## CLI Flags

- `RustHelper.exe --version` — Print version
- `RustHelper.exe --minimized` — Launch minimized to tray
- `RustHelper.exe --diag` — Read-only FX506HF ACPI/GPU/battery/display diagnostics
- `RustHelper.exe --battery-report` — Generate battery report (without launching browser elevated)
- `RustHelper.exe --battery-report-gen` — Internal elevated HTML report generator
- `RustHelper.exe --services-stop` / `--services-start` — Stop/start ASUS services
- `RustHelper.exe --startup-enable` / `--startup-disable` — Internal elevated startup task updater
- `RustHelper.exe charge` — Apply configured charge limit and exit

---

## Build & Release (`windows-latest` / MSVC)

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build --release
```

Build the Windows installer locally (requires [Inno Setup 6](https://jrsoftware.org/isinfo.php)):
```powershell
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" /DMyAppVersion=0.1.0 installer\RustHelper.iss
```

Tagging `v*` (or running `workflow_dispatch`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml), which runs fmt/clippy/tests, builds `RustHelper.exe`, `RustHelper.zip`, `RustHelper-Setup.exe`, and `SHA256SUMS.txt`, and publishes them to the GitHub Release.
