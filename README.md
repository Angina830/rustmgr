# rustmgr

A fast, GPU-rendered Task Manager alternative for Windows, written in Rust with [GPUI](https://www.gpui.rs/).
Process data comes straight from `NtQuerySystemInformation`, is collected on background threads, and reaches the UI as immutable snapshots, so the interface never blocks on system calls.

> **Status: early alpha (v0.1.0).** The Task Manager part works. The IFEO "replace system Task Manager" mode and the Process Hacker-style deep inspector are planned but **not implemented yet** (see [ROADMAP.md](ROADMAP.md)).

![Roadmap](docs/screenshots/roadmap.png)

## What works today

- **Processes**: Grouped (Apps / Background / Windows), flat and PPID-tree views; resizable columns; sorting; fuzzy search (name, PID, description); "keep selected process in place"; per-process CPU / memory / disk / GPU.
- **Process actions**: End task, end process tree, suspend / resume, priority, CPU affinity, Efficiency Mode (EcoQoS), open file location (respects a custom default file manager), safe restart for `explorer.exe`.
- **Performance**: live 60-second charts for CPU (overall and per core), memory, every physical disk, every network adapter and GPU (3D / copy / video engines, dedicated and shared VRAM).
- **App history, Startup apps, Users, Details, Services** tabs, with start / stop / restart for services and enable / disable for startup entries.
- **Escape hatch**: `Ctrl+Shift+M` (or the titlebar button) opens the native Windows Task Manager. Starting with `Shift` held, or with `--native-taskmgr`, launches `taskmgr.exe` directly. A panic or GPU-init failure writes a crash log to `%LOCALAPPDATA%\rustmgr\`.
- **Run new task**, **always on top**, compact "Fewer details" mode, single instance.
- **Themes**: Strict UI and Task Manager+, each in Dark and Light. **Languages**: English and Russian.

## Screenshots

### Side-by-side tab switching (`Windows Task Manager` vs `rustmgr`)

![Side-by-side comparison](docs/screenshots/comparison.gif)

| Processes | Performance |
| :---: | :---: |
| ![Processes](docs/screenshots/processes.png) | ![Performance](docs/screenshots/performance.png) |

## Benchmark

Measured on **AMD Ryzen 5 5600 (6C/12T), 32 GB RAM, Windows 10 22H2 (10.0.19045)** with **412 live processes** (release build, 1.0 s polling interval, steady-state 5 s average after 6 s warmup).

![Benchmark](docs/screenshots/benchmark.png)

### Tab-Switching Latency (`6.02x` faster on average)

Measured via `PrintWindow` pixel-change detection from click / `Ctrl+Tab` to the first rendered frame of the destination tab (`scripts/bench_tabs.ps1`):

![Tab-switching benchmark](docs/screenshots/benchmark_tabs.png)

| Tab | `Taskmgr.exe` | `rustmgr.exe` | Speedup |
| --- | :---: | :---: | :---: |
| **Users** | 467.5 ms | **29.5 ms** | **15.8x** |
| **Services** | 327.5 ms | **30.4 ms** | **10.8x** |
| **Startup** | 158.1 ms | **30.7 ms** | **5.1x** |
| **Performance** | 109.3 ms | **25.2 ms** | **4.3x** |
| **Processes** | 60.2 ms | **30.4 ms** | **2.0x** |
| **Details** | 60.1 ms | **30.5 ms** | **2.0x** |
| **App history** | 60.1 ms | **29.7 ms** | **2.0x** |
| **Average (all 7 tabs)** | **177.5 ms** | **29.5 ms** | **6.02x** |

### Desktop App Overhead & Startup

| Scenario | CPU (%) | Working Set | Private Bytes | Handles |
| --- | :---: | :---: | :---: | :---: |
| `rustmgr` — Minimized | **0.13%** | 76.8 MB | 80.9 MB | 1,447 |
| `rustmgr` — Processes | **0.26%** | 81.5 MB | 90.9 MB | 1,439 |
| `rustmgr` — Performance (CPU Overall, 20 FPS chart) | 0.80% | 75.0 MB | 79.2 MB | 1,447 |
| `rustmgr` — Performance (12 Logical Cores, 10 FPS) | 0.94% | 75.7 MB | 79.9 MB | 1,447 |
| `rustmgr` — Performance (GPU 0, DXGI + PDH) | 1.12% | 76.6 MB | 80.8 MB | 1,447 |
| `Taskmgr.exe` (Windows baseline, active Processes tab) | 0.31% | **69.0 MB** | **41.1 MB** | **~684** |

- **Cold start to visible window**: `rustmgr` **176.4 ms** median (`p95`: **188.3 ms**, 5 runs) vs `Taskmgr.exe` **160.9 ms**.
- **20 s fast-poll soak test** (250 ms polling = ~80 ticks on Performance): **-14.93 MB** Private Bytes delta (initial icon/metadata working buffers released), **+1** handle (`1338 -> 1339`).

### Backend Microbenchmarks (`sys-core`)

Reproduce locally with `cargo run --release -p sys-core --example bench` (or `scripts/bench.ps1` for the full suite):

| Benchmark | Iterations | Min | Median (p50) | p95 | Max |
| --- | :---: | :---: | :---: | :---: | :---: |
| `process_collect_ntapi` (`NtQuerySystemInformation`, 412 procs) | 100 | 2.16 ms | **2.81 ms** | 4.18 ms | 5.55 ms |
| `view_project_flat` (sort 412 procs by CPU) | 500 | 15.8 us | **15.9 us** | 16.3 us | 28.2 us |
| `view_project_tree` (PPID hierarchy, 412 procs) | 500 | 23.8 us | **24.6 us** | 28.0 us | 61.2 us |
| `view_project_grouped` (group & aggregate, 412 procs) | 500 | 60.6 us | **61.5 us** | 71.4 us | 116.6 us |
| `fuzzy_search_svchost` (`nucleo-matcher`, 412 procs) | 500 | 45.5 us | **46.1 us** | 61.8 us | 99.7 us |
| `telemetry_cpu` (system + 12 logical cores) | 500 | 2.24 ms | **2.61 ms** | 3.35 ms | 4.75 ms |
| `telemetry_memory` (RAM, commit, pools) | 500 | 2.13 ms | **2.46 ms** | 3.12 ms | 4.10 ms |
| `telemetry_network` (`GetIfTable2`, all adapters) | 100 | 398.6 us | **401.7 us** | 443.4 us | 526.1 us |
| `telemetry_disk` (PDH + volumes) | 40 | 36.0 us | **37.5 us** | 84.2 us | 96.2 us |
| `telemetry_gpu` (DXGI + PDH engines) | 40 | 726.4 us | **729.3 us** | 760.4 us | 974.9 us |
| `live_full_tick` (all collectors + history update) | 30 | 9.13 ms | **10.60 ms** | 12.27 ms | 12.91 ms |

## Build and run

Requires Rust 1.95+ on Windows (`x86_64-pc-windows-msvc`, selected by `rust-toolchain.toml`) and the MSVC build tools.

```powershell
cargo run --release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Use the **release** build. Debug builds of GPUI apps are very slow and will stutter.

## Workspace layout

```text
crates/
  sys-core/   Windows telemetry and process control (no GUI dependencies)
  app/        GPUI desktop frontend (rustmgr.exe)
```

## Notes

- Some actions on protected or other-user processes need administrator rights; rustmgr reports access errors instead of failing silently.
- Tools that enumerate and control other processes can trigger antivirus heuristics. The source is here to read and build yourself.
- Unaffiliated with Process Hacker / System Informer or Microsoft.

## License

MIT, see [LICENSE-MIT](LICENSE-MIT).
