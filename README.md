# rustmgr

[![CI](https://github.com/Angina830/rustmgr/actions/workflows/ci.yml/badge.svg)](https://github.com/Angina830/rustmgr/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Angina830/rustmgr?include_prereleases&label=release)](https://github.com/Angina830/rustmgr/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE-MIT)
![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6.svg)

English | [Installation](#installation) | [Comparison](#why-rustmgr) | [Benchmarks](#benchmark) | [Code Signing Policy](#code-signing-policy) | [Русская версия](#русская-версия)

A fast, GPU-rendered Task Manager alternative for Windows, written in Rust with [GPUI](https://www.gpui.rs/).
Process data comes straight from `NtQuerySystemInformation`, is collected on background threads, and reaches the UI as immutable snapshots, so the interface never blocks on system calls.

https://github.com/user-attachments/assets/b8c18c74-f562-42b0-a009-33f29c4b10b5

> **Status: all 7 roadmap phases shipped (`7 / 7`).** Core Task Manager, Deep Process Inspector with Virtual Memory Map & `.dmp` minidumps (Phases 3 & 6), reversible IFEO `taskmgr.exe` replacement + hardened `rustmgr-svc` helper service (Phase 4), RAM optimization / Eco 1 FPS charts / High-DPI & multi-GPU hardening, and NSIS/Scoop/WinGet release packaging (Phase 6) are complete (see [ROADMAP.md](ROADMAP.md)).
>
> **AI Disclosure:** This project was built with heavy assistance from AI coding agents (code generation, Win32/GPUI UI layout, refactoring, and benchmark scripts) under human direction, live testing, and strict automated checks (`cargo test`, `cargo clippy -D warnings`).

![Roadmap](docs/screenshots/roadmap.png)

## What works today

- **Processes**: Grouped (Apps / Background / Windows), flat and PPID-tree views; resizable columns; sorting; fuzzy search (name, PID, description) plus `:PORT` / `port:PORT` socket lookup; "keep selected process in place"; per-process CPU / memory / disk / GPU; lazy visible-row icon caching (bounded 192-texture LRU).
- **Process actions, dumps & UAC**: End task, end process tree, suspend / resume, priority, CPU affinity, Efficiency Mode (EcoQoS), **Create Mini / Full Dump (`.dmp`)** via dynamically loaded `dbghelp.dll` (`MiniDumpWriteDump`), open file location (respects a custom default file manager), safe restart for `explorer.exe`, plus a one-click **UAC elevation button / Admin badge** with safe cross-IL single-instance handoff.
- **Deep Process Inspector (Phases 3 & 6)**: Virtualized (`uniform_list`) 6-tab side drawer (`Overview`, `Threads`, `Modules`, `Network`, `Handles`, `Memory`) with smooth wheel scrolling and automatic memory reclamation on close/tab switch:
  - 64-bit & 32-bit WoW64 PEB (command line, working directory, environment) and security token (owner/SID, integrity level, elevation, AppContainer, privileges).
  - Per-PID threads (live CPU%, wait state, `module+offset` start address, Suspend/Resume/Terminate) and loaded DLLs with on-demand cached off-UI `WinVerifyTrust` / `.cat` signature verification.
  - IPv4/IPv6 TCP & UDP sockets, single-pass hang-proof open handles (`CancelSynchronousIo`), and **"Who locks this file?"** (`Ctrl+Shift+L`, Restart Manager + handle scan).
  - **Virtual Memory Map (`VirtualQueryEx`)**: Committed / Private / Image / Mapped totals, `RWX` and unbacked executable highlighting, category filters, cached NT-to-DOS mapped file paths, and click-to-copy.
- **Performance**: live 60-second charts for CPU (overall and per core), memory, every physical disk, every network adapter and multi-GPU adapters (DXGI + PDH 3D / copy / video / compute engines, dedicated and shared VRAM), plus an **Eco 1 FPS charts** mode in **Settings -> Telemetry**.
- **App history, Startup apps, Users, Details, Services** tabs, with start / stop / restart for services and enable / disable for startup entries.
- **IFEO `taskmgr.exe` replacement & 3-tier Escape Hatch (Phase 4)**: Optional, cleanly reversible `taskmgr.exe` (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) replacement from **Settings -> System**. `Ctrl+Shift+M` (titlebar / Settings button), holding `Shift` at startup (without false-triggering `Ctrl+Shift+Esc`), or `--native-taskmgr` opens the native Windows Task Manager via a 3-tier Escape Hatch (atomic RAII / service-watchdog unhook preserving native `autoElevate` & `uiAccess`, `DEBUG_ONLY_THIS_PROCESS` bypass, or elevated trampoline). On any GPU/DirectX initialization failure or GPU panic, rustmgr writes `%LOCALAPPDATA%\rustmgr\crash.log`, automatically unhooks IFEO if active, launches native `taskmgr.exe`, and shows a zero-GPU Win32 notice so you are never stranded.
- **Optional Helper Service (`rustmgr-svc`, Phase 4)**: Hardened local Windows service (`\\.\pipe\rustmgr_svc_v1`, fail-closed SDDL DACL + Medium-IL mandatory label, `PIPE_REJECT_REMOTE_CLIENTS`, per-connection sibling `rustmgr.exe` verification, critical system process protection, bounded 5 s unhook watchdog) managed right from **Settings -> System**. When running, elevated process actions, IFEO toggling, and elevated PEB/Token inspection transparently route through the service with zero UAC prompts (falling back cleanly to standard UAC when not installed).
- **Desktop polish**: Run new task, always on top, compact "Fewer details" mode, cross-IL single instance, High-DPI responsive layouts (125%–200%, down to `860×460`), smooth wheel scrolling across all views.
- **Themes**: Strict UI and Task Manager+, each in Dark and Light. **Languages**: English and Russian.

## Why rustmgr?

| Capability | Windows `Taskmgr.exe` | Process Explorer / System Informer | `rustmgr` |
| --- | :---: | :---: | :---: |
| **GPU-rendered UI + non-blocking NTAPI polling** | No (UI stutters) | GDI / Win32 | **Yes (GPUI + `ArcSwap`)** |
| **Average tab switch latency** | 177.5 ms | Fast | **27.0 ms (6.57x faster)** |
| **PEB, Token, Threads, DLL signatures, Handles** | No | Yes | **Yes (virtualized)** |
| **`VirtualQueryEx` Memory Map (`RWX` / unbacked)** | No | Yes | **Yes** |
| **`:PORT` socket search & "Who locks this file?"** | Partial / slow | Separate tools | **Built-in (`Ctrl+Shift+L`)** |
| **Reversible IFEO replacement + 3-tier Escape Hatch** | Built-in | Basic (can strand) | **3-tier + GPU/crash auto-unhook** |
| **License & telemetry** | Proprietary | Free / GPL | **MIT, zero telemetry** |

## Screenshots

### Side-by-side tab switching (`Windows Task Manager` vs `rustmgr`)

![Side-by-side comparison](docs/screenshots/comparison.gif)

| Processes | Performance |
| :---: | :---: |
| ![Processes](docs/screenshots/processes.png) | ![Performance](docs/screenshots/performance.png) |

## Benchmark

Measured on **AMD Ryzen 5 5600 (6C/12T), 32 GB RAM, Windows 10 22H2 (10.0.19045.0)** with **327 live processes** (`v1.3.0` vs `v1.0.0` & `Taskmgr.exe`; `rustmgr` optimized release build with ThinLTO, `/DELAYLOAD`, and non-blocking async PDH startup; 1.0 s polling interval, steady-state 5 s average after 6 s warmup).

![Benchmark](docs/screenshots/benchmark.png)

### Cold Start & Binary Size (vs Previous `v1.0.0` & `Taskmgr.exe`)

Measured from `CreateProcess` (`UseShellExecute = false`) across isolated binaries on identical OS cache state (`CompareIso`, median of runs 2–7):

| Metric | Previous `v1.0.0` (`77ed482`) | `rustmgr` (`main`) | Native `Taskmgr.exe` | Delta vs `v1.0.0` |
| --- | :---: | :---: | :---: | :---: |
| **Window visible (`CreateWindow`)** | 207.4 ms *(frozen empty)* | **188.2 ms** *(137.3 ms resident)* | **163.2 ms** | **-9.3%** |
| **Interactive UI (`WM_NULL` responsive)** | 597.7 ms | **218.8 ms** *(162.0 ms resident)* | — | **2.73x faster (-378.9 ms)** |
| **First painted frame (`PrintWindow`, live CPU%)** | 643.7 ms *(still `0%` CPU)* | **254.4 ms** *(200.5 ms resident)* | — | **2.53x faster (-389.3 ms)** |
| **First cold load after copy (Run 1, interactive)** | 644.7–844.8 ms | **439.5–494.6 ms** | 176.5 ms | **~1.7x faster** |
| **Release binary size (`rustmgr.exe`)** | 26.85 MB (25.60 MiB) | **21.96 MB (20.94 MiB)** | — | **-4.89 MB (-18.2%)** |

> Asynchronous deferred PDH initialization removes the ~358 ms UI-thread freeze during `PdhOpenQueryW` / `PdhAddEnglishCounterW` and overlaps process collection, NTAPI CPU delta sampling, metadata lookup, and COM/DirectWrite cache warming with `D3D11CreateDevice`.

### Tab-Switching Latency (`6.57x` faster on average)

Measured via `PrintWindow` pixel-change detection from click / `Ctrl+Tab` to the first rendered frame of the destination tab (`scripts/bench_tabs.ps1` against captured `Taskmgr.exe` baseline):

![Tab-switching benchmark](docs/screenshots/benchmark_tabs.png)

| Tab | `Taskmgr.exe` | `rustmgr.exe` (`main`) | Speedup |
| --- | :---: | :---: | :---: |
| **Users** | 467.5 ms | **12.3 ms** | **38.0x** |
| **Services** | 327.5 ms | **13.9 ms** | **23.6x** |
| **Startup** | 158.1 ms | **30.1 ms** | **5.3x** |
| **Performance** | 109.3 ms | **36.7 ms** | **3.0x** |
| **App history** | 60.1 ms | **30.2 ms** | **2.0x** |
| **Processes** | 60.2 ms | **30.5 ms** | **2.0x** |
| **Details** | 60.1 ms | **35.1 ms** | **1.7x** |
| **Average (all 7 tabs)** | **177.5 ms** | **27.0 ms** | **6.57x** |

### Desktop App Overhead (`scripts/bench.ps1`, `v1.3.0` vs `v1.0.0` & `Taskmgr.exe`)

Measured on **AMD Ryzen 5 5600 (6C/12T), 32 GB RAM, Windows 10 22H2 (10.0.19045.0)** with **327 live processes** (1.0 s polling, steady-state 5 s average after 6 s warmup):

| Scenario | CPU (%) | Working Set | Private Bytes | Handles |
| --- | :---: | :---: | :---: | :---: |
| `rustmgr v1.3.0` — Minimized | 0.13% | **3.0 MB** | — | — |
| `rustmgr v1.0.0` — Minimized | 0.26% | 71.0 MB | — | — |
| `rustmgr v1.3.0` — Processes | 0.29% | **29.5 MB** | 68.0 MB | 1,302 |
| `rustmgr v1.0.0` — Processes | 0.39% | 80.9 MB | 90.1 MB | 1,435 |
| `rustmgr v1.3.0` — Performance (CPU / GPU 0 / 12 Cores, 20 FPS charts; Eco 1 FPS) | 0.60% / 0.81% / 0.62% (`0.21%` Eco) | **19.9 MB** (CPU) | — | — |
| `rustmgr v1.0.0` — Performance (CPU) | 0.42% | 71.0 MB | — | — |
| `Taskmgr.exe` (Windows baseline, active Processes tab) | **0.10%** | 65.5 MB | **36.7 MB** | **772** |

- **Working Set reduction (`v1.2.1` -> `v1.3.0`, `footprint_audit`)**: `87.58 MB -> 21.40 MB` on **Processes** (`61.20 -> 59.94 MB` Private, `1,437 -> 1,331` Handles), `69.47 MB -> 17.85 MB` on **Performance** (`66.85 -> 66.52 MB` Private, `37 -> 34` Threads, `1,340 -> 1,331` Handles), and `69.61 MB -> 20.43 MB` at 1.5 s (`3.0 MB` at 5 s steady state in `bench.ps1`) when **Minimized** (`67.51 -> 67.12 MB` Private, `1,341 -> 1,332` Handles).
- **`v1.0.0` -> `v1.3.0` (`scripts/bench.ps1`, `327` processes, Processes view)**: Working Set `80.9 -> 29.5 MB` (`-63.5%`, **2.22x lower** than `Taskmgr.exe`'s `65.5 MB` WS; Minimized WS `71.0 -> 3.0 MB`, `-95.8%`), Private Bytes `90.1 -> 68.0 MB` (`-24.5%`), Handles `1,435 -> 1,302` (`-9.3%`), and Release EXE `25.61 -> 21.54 MB` (`-15.9%`). Honest tradeoff: steady CPU is sub-1% and noisy run-to-run (Processes `0.39% -> 0.29%`, Performance CPU `0.42% -> 0.60%` with 20 FPS charts / `0.21%` in Eco 1 FPS mode, Minimized `0.26% -> 0.13%`), and Private Bytes (`68.0 MB`) / Handles (`1,302`) remain above `Taskmgr.exe` (`36.7 MB` / `772`) due to the unedited vendored Direct3D 11 / DXGI / DirectWrite runtime floor.
- **End-to-end startup (`scripts/bench.ps1`, isolated binary, `v1.3.0` vs `v1.0.0`)**: `188.4 ms` vs `195.0 ms` window visible (`-3.4%`), **`209.2 ms` interactive ready** median (`p95`: **`209.8 ms`**) vs `563.9 ms` (`p95`: `569.5 ms`) — **2.70x faster** (`-62.9%`).
- **20 s fast-poll soak test** (250 ms polling): **`+3.74 MB` RAM / `+1` handle**.

### Backend Microbenchmarks (`sys-core`)

Reproduce locally with `cargo run --release -p sys-core --example bench` (or `scripts/bench.ps1` for the full suite):

| Benchmark | Iterations | Min | Median (p50) | p95 | Max |
| --- | :---: | :---: | :---: | :---: | :---: |
| `process_collect_ntapi` (`NtQuerySystemInformation`, 327 procs) | 100 | 1.89 ms | **2.43 ms** | 3.40 ms | 3.87 ms |
| `view_project_flat` (sort 327 procs by CPU) | 500 | 12.2 us | **12.3 us** | 17.4 us | 29.2 us |
| `view_project_tree` (PPID hierarchy, 327 procs) | 500 | 17.8 us | **18.4 us** | 19.2 us | 36.6 us |
| `view_project_grouped` (group & aggregate, 327 procs) | 500 | 63.5 us | **66.4 us** | 77.4 us | 125.8 us |
| `fuzzy_search_svchost` (`nucleo-matcher`, 327 procs) | 500 | 60.7 us | **104.7 us** | 141.2 us | 2.82 ms |
| `telemetry_cpu` (system + 12 logical cores) | 500 | 2.02 ms | **2.61 ms** | 3.25 ms | 5.41 ms |
| `telemetry_memory` (RAM, commit, pools) | 500 | 1.97 ms | **2.74 ms** | 6.29 ms | 14.67 ms |
| `telemetry_network` (`GetIfTable2`, all adapters) | 100 | 486.0 us | **493.8 us** | 609.5 us | 659.8 us |
| `telemetry_disk` (PDH + volumes) | 40 | 37.9 us | **40.1 us** | 101.8 us | 120.6 us |
| `telemetry_gpu` (DXGI + PDH engines) | 40 | 716.8 us | **729.4 us** | 916.9 us | 941.6 us |
| `live_full_tick` (all collectors + history update) | 30 | 8.89 ms | **10.92 ms** | 12.57 ms | 13.17 ms |

## Installation

Pre-built Windows x64 `v1.3.0` release artifacts are published via [GitHub Releases](https://github.com/Angina830/rustmgr/releases/tag/v1.3.0):

- **NSIS Windows Installer (recommended)**: [Download `rustmgr-v1.3.0-windows-x64-setup.exe`](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/rustmgr-v1.3.0-windows-x64-setup.exe) (source in [packaging/nsis/rustmgr.nsi](packaging/nsis/rustmgr.nsi)) — 64-bit Program Files install, optional Start Menu / Desktop shortcuts, opt-in `rustmgr-svc` helper service, and `/S` silent mode. The uninstaller automatically runs `rustmgr.exe --disable-ifeo` and `--uninstall-service` before deleting files so Windows Task Manager is always restored cleanly.
- **Portable ZIP**: [Download `rustmgr-v1.3.0-windows-x64.zip`](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/rustmgr-v1.3.0-windows-x64.zip) — Extract anywhere and run `rustmgr.exe` (keep `rustmgr-svc.exe` in the same folder if you plan to enable the optional helper service).
- **Scoop** ([Angina830/scoop-bucket](https://github.com/Angina830/scoop-bucket) / [packaging/scoop/rustmgr.json](packaging/scoop/rustmgr.json)):
  ```powershell
  scoop bucket add angina830 https://github.com/Angina830/scoop-bucket
  scoop install angina830/rustmgr
  ```
  Includes a `pre_uninstall` hook that safely unhooks IFEO and removes `rustmgr-svc` before removal.
- **WinGet** (v1.6.0 manifests in [packaging/winget/](packaging/winget/), validated via `winget validate`):
  ```powershell
  winget install --manifest .\packaging\winget
  ```
  *(Ready for `microsoft/winget-pkgs` submission as `Angina830.rustmgr`.)*
- **Verify downloads**: Check [SHA256SUMS.txt](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/SHA256SUMS.txt) or verify GitHub build provenance with `gh attestation verify rustmgr-v1.3.0-windows-x64-setup.exe --owner Angina830`.

## Build and run

Requires Rust 1.95+ on Windows (`x86_64-pc-windows-msvc`, selected by `rust-toolchain.toml`) and the MSVC build tools.

```powershell
cargo build --release --workspace
cargo run --release -p rustmgr
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Use the **release** build (`target\release\rustmgr.exe`, plus optional `target\release\rustmgr-svc.exe` in the same folder). Debug builds of GPUI apps are very slow and will stutter.

## Workspace layout

```text
crates/
  sys-core/   Windows telemetry, process control, deep inspector, memory map, minidump, IFEO & IPC (no GUI)
  service/    Optional hardened Windows Helper Service (rustmgr-svc.exe)
  app/        GPUI desktop frontend (rustmgr.exe)
packaging/
  nsis/       64-bit NSIS installer with safe IFEO/service uninstaller
  scoop/      Scoop manifest with pre_uninstall safety hook
  winget/     WinGet v1.6.0 multi-file manifests
```

## Code Signing Policy

- **Reproducible CI builds & provenance**: Official release artifacts (`rustmgr-v<ver>-windows-x64.zip` and `rustmgr-v<ver>-windows-x64-setup.exe`) are built exclusively from public GitHub Actions ([.github/workflows/release.yml](.github/workflows/release.yml)) on `windows-latest`, published alongside `SHA256SUMS.txt` and **GitHub Artifact Attestations** (`actions/attest-build-provenance@v2`, verifiable via `gh attestation verify <file> --owner Angina830`).
- **SignPath Foundation Authenticode signing**: [.github/workflows/release.yml](.github/workflows/release.yml) integrates automated Authenticode signing via `signpath/github-action-submit-signing-request@v1` (`project-slug: rustmgr`, `signing-policy-slug: release-signing`), currently inactive because the SignPath Foundation application was declined for now due to low project popularity (it can be re-submitted later) (*Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/)*). Until then, releases are verified via `SHA256SUMS.txt` and GitHub build provenance attestations.
- **Roles & governance**: Commits and tagged releases from `main` are reviewed and approved by the project maintainer (`@Angina830`).
- **Privacy**: `rustmgr` collects zero telemetry and makes zero network connections.

## Notes & FAQ

- **Why does Windows SmartScreen warn on first launch?** Release binaries are currently unsigned (the SignPath Foundation application was declined for now due to low project popularity). You can verify exact CI build provenance via `SHA256SUMS.txt` and `gh attestation verify <file> --owner Angina830`, or build from source yourself.
- **How do I restore the native Windows Task Manager if IFEO is enabled?** Press `Ctrl+Shift+M` inside `rustmgr`, hold `Shift` while launching, run `rustmgr.exe --native-taskmgr` / `rustmgr.exe --disable-ifeo`, or simply uninstall. Any startup crash or GPU driver failure also auto-unhooks IFEO and launches native `taskmgr.exe`.
- **Permissions**: Actions on protected or other-user processes need administrator rights (use the titlebar **UAC** button or install the optional `rustmgr-svc` helper service in **Settings -> System**); `rustmgr` reports access errors instead of failing silently.
- **Antivirus heuristics**: Tools that enumerate and inspect other processes can trigger heuristics. The entire source is open to inspect and build yourself.
- Unaffiliated with Process Hacker / System Informer or Microsoft.

## License

MIT, see [LICENSE-MIT](LICENSE-MIT).

---

<a id="русская-версия"></a>

## Русская версия

[↑ Наверх (English)](#rustmgr)

**rustmgr** — быстрая альтернатива Диспетчеру задач Windows 10/11 на языке **Rust** с GPU-ускоренным интерфейсом на [GPUI](https://www.gpui.rs/).
Все системные вызовы (`NtQuerySystemInformation`, DXGI, PDH, Win32 API) вынесены в фоновые потоки и передаются в интерфейс в виде иммутабельных снапшотов, поэтому UI не фризит даже при высокой нагрузке.

> **Статус: реализованы все 7 фаз дорожной карты (`7 / 7`).** Работают основной Диспетчер задач, глубокий инспектор процессов с картой памяти и минидампами `.dmp` (Фазы 3 и 6), опциональная обратимая замена `taskmgr.exe` через IFEO и защищённый сервис `rustmgr-svc` (Фаза 4), оптимизация ОЗУ / Эко-режим графиков 1 FPS / High-DPI и multi-GPU, а также установщик NSIS, манифесты Scoop/WinGet и релизный CI (Фаза 6; см. [ROADMAP.md](ROADMAP.md)).
>
> **Использование нейросетей (AI Disclosure):** Проект разработан при активном участии AI-агентов (генерация кода, вёрстка GPUI-интерфейса, рефакторинг, скрипты бенчмарков) под управлением и проверкой автора на живой системе, с обязательным прогоном `cargo test` и `cargo clippy -D warnings`.

### Что уже работает

- **Процессы:** режимы *Группы* (Приложения / Фоновые / Windows), *Список* и *Дерево (PPID)*; изменение ширины колонок мышкой; сортировка; мгновенный fuzzy-поиск (имя, PID, путь) и поиск по портам (`:PORT` / `port:PORT`); опция **«Удерживать выбранный процесс на месте»**; по-процессная загрузка ЦП / ОЗУ / Диска / ГП; ленивое извлечение иконок только для видимых строк (LRU-кэш на 192 текстуры).
- **Действия над процессами, дампы и UAC:** завершить задачу, завершить дерево процессов, заморозить/возобновить (`Suspend/Resume`), приоритет, привязка к ядрам (`CPU Affinity`), режим эффективности (`EcoQoS`), **создание Mini/Full дампов (`.dmp`)** через динамически загружаемый `dbghelp.dll` (`MiniDumpWriteDump`), открытие расположения файла (с поддержкой кастомных файловых менеджеров вроде `rustyfiles`), безопасный **перезапуск `explorer.exe`**, а также кнопка **UAC / бейдж Admin** в шапке с безопасной передачей единственного экземпляра между уровнями целостности.
- **Глубокий инспектор процессов (Фазы 3 и 6):** виртуализированная (`uniform_list`) боковая панель из 6 вкладок (`Обзор`, `Потоки`, `Модули`, `Сеть`, `Хэндлы`, `Память`) с плавным скроллом и освобождением памяти при закрытии/переключении вкладок:
  - PEB 64-bit и 32-bit WoW64 (командная строка, рабочая папка, переменные окружения) и токен безопасности (владелец/SID, Integrity Level, UAC, AppContainer, привилегии).
  - Потоки (CPU%, состояние ожидания, стартовый адрес `module+offset`, заморозка/завершение) и загруженные DLL с кэшированной проверкой цифровых подписей (`WinVerifyTrust` + `.cat`) по кнопке **«Проверить подписи»**.
  - Сокеты TCP/UDP IPv4/IPv6, однопроходный зависание-устойчивый список хэндлов (`CancelSynchronousIo`) и инструмент **«Кто блокирует файл?»** (`Ctrl+Shift+L`, Restart Manager + скан хэндлов).
  - **Карта виртуальной памяти (`VirtualQueryEx`):** сводка Committed / Private / Image / Mapped, подсветка `RWX` и неподтверждённых исполняемых регионов, фильтры по типам, кэшированные пути отображённых файлов и копирование по клику.
- **Производительность:** живые графики за 60 секунд для ЦП (общий и по логическим ядрам), памяти, каждого физического диска, каждого сетевого адаптера и систем с несколькими видеокартами (DXGI + PDH: 3D / Copy / Video / Compute, выделенная и общая видеопамять), а также **Эко-режим графиков (1 FPS)** в **Настройки → Телеметрия**.
- **Дополнительные вкладки:** Журнал приложений, Автозагрузка (включение/отключение), Пользователи, Подробности, Службы (запуск/остановка/перезапуск).
- **Замена `taskmgr.exe` через IFEO и 3-уровневый Escape Hatch (Фаза 4):** опциональная полностью обратимая замена системного Диспетчера задач (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) из **Настройки → Система**. Кнопка в шапке / `Ctrl+Shift+M`, удержание `Shift` при запуске (без ложного срабатывания на `Ctrl+Shift+Esc`) или флаг `--native-taskmgr` запускают оригинальный `taskmgr.exe` через 3-уровневый Escape Hatch (атомарное снятие перехвата с сохранением `autoElevate` и `uiAccess`, обход `DEBUG_ONLY_THIS_PROCESS` или повышенный трамплин). При любом сбое GPU/DirectX при запуске или GPU-панике `rustmgr` записывает `%LOCALAPPDATA%\rustmgr\crash.log`, автоматически снимает IFEO, запускает штатный `taskmgr.exe` и показывает нативное Win32-уведомление без GPU.
- **Опциональный вспомогательный сервис `rustmgr-svc` (Фаза 4):** защищённая локальная служба Windows (`\\.\pipe\rustmgr_svc_v1`, строгий SDDL + Medium-IL, `PIPE_REJECT_REMOTE_CLIENTS`, проверка соседнего бинарника `rustmgr.exe` на каждое подключение, защита критических системных процессов, 5-секундный watchdog восстановления IFEO) с управлением прямо из **Настройки → Система**. При активном сервисе повышенные действия над процессами, переключение IFEO и инспекция PEB/токена выполняются прозрачно без окон UAC (без сервиса сохраняется стандартная кнопка UAC).
- **Удобства:** «Запустить новую задачу», «Поверх всех окон», компактный вид «Меньше подробностей», один экземпляр окна, адаптивная вёрстка под High-DPI (125%–200%, от `860×460`), плавная прокрутка колёсиком во всех списках.
- **Темы и языки:** *Strict UI* и *Task Manager+* (Тёмная и Светлая темы), русский и английский языки.

### Установка и политика подписи кода

- **Установщик NSIS (рекомендуется):** [Скачать `rustmgr-v1.3.0-windows-x64-setup.exe`](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/rustmgr-v1.3.0-windows-x64-setup.exe) ([packaging/nsis/rustmgr.nsi](packaging/nsis/rustmgr.nsi)) — установка в 64-битный `Program Files`, опциональная установка `rustmgr-svc`, тихий режим `/S`. Деинсталлятор автоматически вызывает `rustmgr.exe --disable-ifeo` и `--uninstall-service` до удаления файлов.
- **Портативный ZIP:** [Скачать `rustmgr-v1.3.0-windows-x64.zip`](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/rustmgr-v1.3.0-windows-x64.zip) — распакуйте в любую папку и запустите `rustmgr.exe` (оставьте `rustmgr-svc.exe` рядом для опционального сервиса).
- **Scoop** ([Angina830/scoop-bucket](https://github.com/Angina830/scoop-bucket)) с безопасным `pre_uninstall`-хуком (`scoop bucket add angina830 https://github.com/Angina830/scoop-bucket; scoop install angina830/rustmgr`) и **WinGet** v1.6.0 ([packaging/winget/](packaging/winget/)).
- **Политика подписи кода и проверка сборок:** официальные релизы собираются публично через GitHub Actions ([.github/workflows/release.yml](.github/workflows/release.yml)) с [SHA256SUMS.txt](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/SHA256SUMS.txt) и **GitHub Artifact Attestations** (`gh attestation verify <file> --owner Angina830`). В релизный workflow интегрирована автоматическая Authenticode-подпись через **SignPath Foundation** (*Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/)*), сейчас неактивна: заявку SignPath Foundation пока отклонили из-за низкой популярности проекта; поэтому подлинность проверяется по `SHA256SUMS.txt` и build-provenance аттестациям. `rustmgr` не собирает телеметрию и не совершает сетевых запросов.

### Краткие итоги бенчмарков (подробнее в [таблицах выше](#benchmark))

- **Холодный старт (`v1.3.0` vs `v1.0.0`):** `188.4 мс` до показа окна (против `195.0 мс`, `-3.4%`), **`209.2 мс`** медиана до интерактивной готовности (`209.8 мс` p95) против `563.9 мс` (`569.5 мс` p95) — в **2.70× быстрее** (`-62.9%`); релизный EXE `21.54 MB` вместо `25.61 MB` (`-15.9%`).
- **Переключение вкладок в среднем в 6.57× быстрее**, чем в стандартном Диспетчере задач Windows (`27.0 мс` против `177.5 мс`; на `Пользователях` и `Службах` — в `24–38×` быстрее).
- **CPU и память (`v1.3.0` vs `v1.0.0`, `327` процессов):** в `Процессах` — Working Set `29.5 MB` (против `80.9 MB`, `-63.5%`), Private Bytes `68.0 MB` (против `90.1 MB`, `-24.5%`), хэндлы `1,302` (против `1,435`, `-9.3%`), CPU `0.29%` (против `0.39%`); в свёрнутом состоянии — `0.13%` CPU (против `0.26%`) и **`3.0 MB` WS** (против `71.0 MB`, `-95.8%`); на живых 20 FPS графиках `Performance` — `0.60%` / `0.81%` / `0.62%` CPU (CPU / GPU 0 / 12 Cores; `0.21%` в режиме `Eco 1 FPS`) и **`19.9 MB` WS** (против `0.42%` CPU и `71.0 MB` WS у `v1.0.0`); 20-секундный soak @ 250 мс дал **`+3.74 MB` RAM / `+1` хэндл**.
- **Баланс и компромиссы:** рабочий набор (`3.0–29.5 MB` WS) в **~2.22–22× ниже**, чем у `Taskmgr.exe` (`65.5 MB` WS в `Процессах`), CPU остаётся ниже 1% и шумит от запуска к запуску (`0.39% -> 0.29%` в `Процессах`, `0.42% -> 0.60%` в `Performance` при 20 FPS графиках), тогда как Private Bytes (`68.0 MB` против `36.7 MB` у `Taskmgr.exe`) и `1,302` хэндлов (против `772` у `Taskmgr.exe`) отражают базовый слой неизменённого вендорного Direct3D 11 / DXGI / DirectWrite рантайма.

### Сборка и запуск

Нужен Rust 1.95+ под Windows (`x86_64-pc-windows-msvc` выбирается автоматически через `rust-toolchain.toml`) и инструменты сборки MSVC:

```powershell
cargo build --release --workspace
cargo run --release -p rustmgr
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

> Используйте именно **`--release`** сборку (`target\release\rustmgr.exe` и опциональный `target\release\rustmgr-svc.exe` рядом) — debug-сборка GPUI работает заметно медленнее и может подтормаживать.

### Примечания и частые вопросы

- **Почему Windows SmartScreen предупреждает при первом запуске?** Релизные бинари пока не имеют Authenticode-подписи (заявку SignPath Foundation отклонили из-за низкой популярности проекта). Подлинность сборки всегда можно проверить через [SHA256SUMS.txt](https://github.com/Angina830/rustmgr/releases/download/v1.3.0/SHA256SUMS.txt) и `gh attestation verify <file> --owner Angina830`, либо собрать из исходников.
- **Как вернуть стандартный Диспетчер задач, если включён IFEO?** Нажмите `Ctrl+Shift+M` внутри `rustmgr`, удерживайте `Shift` при запуске, выполните `rustmgr.exe --native-taskmgr` / `--disable-ifeo` или удалите программу через установщик (деинсталлятор снимает IFEO автоматически). Любой краш или сбой GPU при старте также сам откатывает IFEO и запускает штатный `taskmgr.exe`.
- Действия над защищёнными и чужими процессами требуют прав администратора (воспользуйтесь кнопкой **UAC** в шапке или установите опциональный сервис `rustmgr-svc` в **Настройки → Система**).
- Утилиты, перебирающие и управляющие процессами, могут вызывать эвристику антивирусов; весь исходный код открыт для аудита и самостоятельной сборки.
- Проект не связан с Process Hacker / System Informer или Microsoft. Лицензия — [MIT](LICENSE-MIT).