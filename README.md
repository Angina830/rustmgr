# rustmgr

[![CI](https://github.com/Angina830/rustmgr/actions/workflows/ci.yml/badge.svg)](https://github.com/Angina830/rustmgr/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Angina830/rustmgr?include_prereleases&label=release)](https://github.com/Angina830/rustmgr/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE-MIT)
![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6.svg)

English | [Benchmarks](#benchmark) | [Русская версия](#русская-версия)

A fast, GPU-rendered Task Manager alternative for Windows, written in Rust with [GPUI](https://www.gpui.rs/).
Process data comes straight from `NtQuerySystemInformation`, is collected on background threads, and reaches the UI as immutable snapshots, so the interface never blocks on system calls.

> **Status: alpha (Phases 0–5 complete; 6/7 roadmap phases shipped).** Core Task Manager, the Process Hacker-style Deep Process Inspector (Phase 3), and optional reversible IFEO `taskmgr.exe` replacement + hardened `rustmgr-svc` helper service (Phase 4) are implemented. Phase 6 (memory map, minidumps, High-DPI/multi-GPU verification, installer & `winget`/`scoop`) is planned next (see [ROADMAP.md](ROADMAP.md)).
>
> **AI Disclosure:** This project was built with heavy assistance from AI coding agents (code generation, Win32/GPUI UI layout, refactoring, and benchmark scripts) under human direction, live testing, and strict automated checks (`cargo test`, `cargo clippy -D warnings`).

![Roadmap](docs/screenshots/roadmap.png)

## What works today

- **Processes**: Grouped (Apps / Background / Windows), flat and PPID-tree views; resizable columns; sorting; fuzzy search (name, PID, description) plus `:PORT` / `port:PORT` socket lookup; "keep selected process in place"; per-process CPU / memory / disk / GPU.
- **Process actions & UAC**: End task, end process tree, suspend / resume, priority, CPU affinity, Efficiency Mode (EcoQoS), open file location (respects a custom default file manager), safe restart for `explorer.exe`, plus a one-click **UAC elevation button / Admin badge** with safe cross-IL single-instance handoff.
- **Deep Process Inspector (Phase 3)**: Tabbed side drawer (`Overview`, `Threads`, `Modules`, `Network`, `Handles`) reading 64-bit & 32-bit WoW64 PEB (command line, working directory, environment), security token (owner/SID, integrity level, elevation, AppContainer, privileges), per-PID threads (live CPU%, wait state, `module+offset` start address, Suspend/Resume/Terminate), loaded DLLs with cached off-UI `WinVerifyTrust` / `.cat` signature checks, IPv4/IPv6 TCP & UDP sockets, hang-proof open handles (`CancelSynchronousIo`), and **"Who locks this file?"** (`Ctrl+Shift+L`, Restart Manager + handle scan).
- **Performance**: live 60-second charts for CPU (overall and per core), memory, every physical disk, every network adapter and GPU (3D / copy / video engines, dedicated and shared VRAM).
- **App history, Startup apps, Users, Details, Services** tabs, with start / stop / restart for services and enable / disable for startup entries.
- **IFEO `taskmgr.exe` replacement & 3-tier Escape Hatch (Phase 4)**: Optional, cleanly reversible `taskmgr.exe` (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) replacement from **Settings -> System**. `Ctrl+Shift+M` (titlebar / Settings button), holding `Shift` at startup (without false-triggering `Ctrl+Shift+Esc`), or `--native-taskmgr` opens the native Windows Task Manager via a 3-tier Escape Hatch (atomic RAII / service-watchdog unhook preserving native `autoElevate` & `uiAccess`, `DEBUG_ONLY_THIS_PROCESS` bypass, or elevated trampoline). A panic or GPU-init failure automatically unhooks IFEO and writes a crash log to `%LOCALAPPDATA%\rustmgr\`.
- **Optional Helper Service (`rustmgr-svc`, Phase 4)**: Hardened local Windows service (`\\.\pipe\rustmgr_svc_v1`, fail-closed SDDL DACL + Medium-IL mandatory label, `PIPE_REJECT_REMOTE_CLIENTS`, per-connection sibling `rustmgr.exe` verification, critical system process protection, bounded 5 s unhook watchdog) managed right from **Settings -> System**. When running, elevated process actions, IFEO toggling, and elevated PEB/Token inspection transparently route through the service with zero UAC prompts (falling back cleanly to standard UAC when not installed).
- **Run new task**, **always on top**, compact "Fewer details" mode, cross-IL single instance.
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
cargo build --release --workspace
cargo run --release -p rustmgr
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Use the **release** build (`target\release\rustmgr.exe`, plus optional `target\release\rustmgr-svc.exe` in the same folder). Debug builds of GPUI apps are very slow and will stutter.

## Workspace layout

```text
crates/
  sys-core/   Windows telemetry, process control, deep inspector, IFEO & IPC (no GUI dependencies)
  service/    Optional hardened Windows Helper Service (rustmgr-svc.exe)
  app/        GPUI desktop frontend (rustmgr.exe)
```

## Notes

- Actions on protected or other-user processes need administrator rights (use the titlebar **UAC** button or install the optional `rustmgr-svc` helper service in **Settings -> System**); rustmgr reports access errors instead of failing silently.
- Tools that enumerate and control other processes can trigger antivirus heuristics. The source is here to read and build yourself.
- Unaffiliated with Process Hacker / System Informer or Microsoft.

## License

MIT, see [LICENSE-MIT](LICENSE-MIT).

---

<a id="русская-версия"></a>

## Русская версия

[↑ Наверх (English)](#rustmgr)

**rustmgr** — быстрая альтернатива Диспетчеру задач Windows 10/11 на языке **Rust** с GPU-ускоренным интерфейсом на [GPUI](https://www.gpui.rs/).
Все системные вызовы (`NtQuerySystemInformation`, DXGI, PDH, Win32 API) вынесены в фоновые потоки и передаются в интерфейс в виде иммутабельных снапшотов, поэтому UI не фризит даже при высокой нагрузке.

> **Статус: альфа (фазы 0–5 завершены; реализовано 6 из 7 фаз дорожной карты).** Работают основной Диспетчер задач, глубокий инспектор процессов в стиле Process Hacker (Фаза 3), а также опциональная обратимая замена системного `taskmgr.exe` через IFEO и защищённый вспомогательный сервис `rustmgr-svc` (Фаза 4). В планах на Фазу 6 — карта памяти, минидампы, проверка High-DPI/multi-GPU и установщик / `winget` / `scoop` (см. [ROADMAP.md](ROADMAP.md)).
>
> **Использование нейросетей (AI Disclosure):** Проект разработан при активном участии AI-агентов (генерация кода, вёрстка GPUI-интерфейса, рефакторинг, скрипты бенчмарков) под управлением и проверкой автора на живой системе, с обязательным прогоном `cargo test` и `cargo clippy -D warnings`.

### Что уже работает

- **Процессы:** режимы *Группы* (Приложения / Фоновые / Windows), *Список* и *Дерево (PPID)*; изменение ширины колонок мышкой; сортировка; мгновенный fuzzy-поиск (имя, PID, путь) и поиск по портам (`:PORT` / `port:PORT`); опция **«Удерживать выбранный процесс на месте»**; по-процессная загрузка ЦП / ОЗУ / Диска / ГП.
- **Действия над процессами и UAC:** завершить задачу, завершить дерево процессов, заморозить/возобновить (`Suspend/Resume`), приоритет, привязка к ядрам (`CPU Affinity`), режим эффективности (`EcoQoS`), открытие расположения файла (с поддержкой кастомных файловых менеджеров вроде `rustyfiles`), безопасный **перезапуск `explorer.exe`**, а также кнопка повышения прав **UAC / бейдж Admin** в шапке с безопасной передачей единственного экземпляра между уровнями целостности.
- **Глубокий инспектор процессов (Фаза 3):** боковая панель с вкладками (`Обзор`, `Потоки`, `Модули`, `Сеть`, `Хэндлы`) — чтение PEB 64-bit и 32-bit WoW64 (командная строка, рабочая папка, переменные окружения), токен безопасности (владелец/SID, Integrity Level, UAC, AppContainer, привилегии), потоки (CPU%, состояние ожидания, стартовый адрес `module+offset`, заморозка/завершение), загруженные DLL с кэшированной проверкой цифровых подписей (`WinVerifyTrust` + `.cat`), сокеты TCP/UDP IPv4/IPv6, зависание-устойчивый список хэндлов (`CancelSynchronousIo`) и инструмент **«Кто блокирует файл?»** (`Ctrl+Shift+L`, Restart Manager + скан хэндлов).
- **Производительность:** живые графики за 60 секунд для ЦП (общий и по логическим ядрам), памяти, каждого физического диска, каждого сетевого адаптера и видеокарты (движки 3D / Copy / Video, выделенная и общая видеопамять).
- **Дополнительные вкладки:** Журнал приложений, Автозагрузка (включение/отключение), Пользователи, Подробности, Службы (запуск/остановка/перезапуск).
- **Замена `taskmgr.exe` через IFEO и 3-уровневый Escape Hatch (Фаза 4):** опциональная полностью обратимая замена системного Диспетчера задач (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) из **Настройки → Система**. Кнопка в шапке / `Ctrl+Shift+M`, удержание `Shift` при запуске (без ложного срабатывания на `Ctrl+Shift+Esc`) или флаг `--native-taskmgr` запускают оригинальный `taskmgr.exe` через 3-уровневый Escape Hatch (атомарное временное снятие перехвата с сохранением `autoElevate` и `uiAccess`, обход `DEBUG_ONLY_THIS_PROCESS` или повышенный трамплин). При панике или сбое инициализации GPU перехват IFEO снимается автоматически, а краш-лог сохраняется в `%LOCALAPPDATA%\rustmgr\`.
- **Опциональный вспомогательный сервис `rustmgr-svc` (Фаза 4):** защищённая локальная служба Windows (`\\.\pipe\rustmgr_svc_v1`, строгий SDDL + Medium-IL, `PIPE_REJECT_REMOTE_CLIENTS`, проверка соседнего бинарника `rustmgr.exe` на каждое подключение, защита критических системных процессов, 5-секундный watchdog восстановления IFEO) с управлением прямо из **Настройки → Система**. При активном сервисе повышенные действия над процессами, переключение IFEO и инспекция PEB/токена выполняются прозрачно без окон UAC (без сервиса сохраняется стандартная кнопка UAC).
- **Удобства:** диалог «Запустить новую задачу», режим «Поверх всех окон», компактный вид «Меньше подробностей», один экземпляр окна.
- **Темы и языки:** *Strict UI* и *Task Manager+* (Тёмная и Светлая темы), русский и английский языки.

### Краткие итоги бенчмарков (подробнее в [таблицах выше](#benchmark))

- **Переключение вкладок в среднем в 6.02× быстрее**, чем в стандартном Диспетчере задач Windows (`29.5 мс` против `177.5 мс`; на `Пользователях` и `Службах` — в `10–15×` быстрее).
- **CPU на вкладке процессов:** `0.26%` (против `0.31%` у `Taskmgr.exe`) и `0.13%` в свёрнутом состоянии; полный тик сбора всех 412 процессов на `sys-core` занимает `2.81 мс`.
- **Компромиссы:** выше потребление ОЗУ (`81.5 MB` Working Set против `69.0 MB` у `Taskmgr.exe` из-за GPU-буферов и кэша иконок) и `0.80–1.12%` CPU при отрисовке плавных 20 FPS графиков.

### Сборка и запуск

Нужен Rust 1.95+ под Windows (`x86_64-pc-windows-msvc` выбирается автоматически через `rust-toolchain.toml`) и инструменты сборки MSVC:

```powershell
cargo build --release --workspace
cargo run --release -p rustmgr
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

> Используйте именно **`--release`** сборку (`target\release\rustmgr.exe` и опциональный `target\release\rustmgr-svc.exe` рядом) — debug-сборка GPUI работает заметно медленнее и может подтормаживать.

### Примечания

- Действия над защищёнными и чужими процессами требуют прав администратора (воспользуйтесь кнопкой **UAC** в шапке или установите опциональный сервис `rustmgr-svc` в **Настройки → Система**).
- Утилиты, перебирающие и управляющие процессами, могут вызывать эвристику антивирусов; весь исходный код открыт для аудита и самостоятельной сборки.
- Проект не связан с Process Hacker / System Informer или Microsoft. Лицензия — [MIT](LICENSE-MIT).
