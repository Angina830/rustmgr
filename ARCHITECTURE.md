# rustmgr Architecture

High-performance, low-GPU Windows 10/11 Task Manager replacement in Rust + GPUI.
Workspace crates: `crates/sys-core` (zero-GUI Win32/NTAPI core), `crates/service` (optional `rustmgr-svc`), `crates/app` (GPUI frontend `rustmgr.exe`), plus patched `vendor/gpui` via `[patch.crates-io]`.

## Runtime Data Flow & Threading
- `TelemetryPoller` (`crates/sys-core/src/poller.rs`) samples Win32/NTAPI/DXGI/PDH off the UI thread into lock-free `ArcSwap<SystemSnapshot>` (`snapshot.rs`) and triggers UI wakeups.
- `RustMgrApp` (`crates/app/src/app/mod.rs`) consumes `Arc<SystemSnapshot>`, updates `PerfChartCache` (`app/types.rs`), projects `ProjectedProcessList` (`process_model/`), and renders pure GPUI views (`views/`).
- All blocking Win32/NTAPI/IPC/SCM/Registry/file/crypto calls run on `cx.background_executor()` — NEVER on the GPUI UI thread.
- When running non-elevated with `rustmgr-svc` active, `ServiceClient` (`sys_core::service_ipc`) transparently retries `AccessDenied` actions over `\\.\pipe\rustmgr_svc_v1`.

## 1. `crates/sys-core/` — Zero-GUI Win32 / NTAPI Engine
- `src/lib.rs` — public crate exports.
- `src/error.rs` — `SysError`, Win32 error & `NTSTATUS` classification (`is_access_denied`, timeouts).
- `src/snapshot.rs` — immutable `SystemSnapshot` (`Arc<PerformanceHistory>`, `Arc<[AppHistoryEntry]>`).
- `src/poller.rs` — `TelemetryPoller` background thread with visibility-gated `CollectorDemand` (pause/resume, manual refresh, minimized/tab gating).
- `src/failover.rs` — `%LOCALAPPDATA%\rustmgr\crash.log`, Shift-at-startup check, zero-GPU `MessageBoxW`, emergency `taskmgr.exe` launch.
- `src/startup.rs` — Registry (`Run`, `StartupApproved`) & Startup folder enumeration and enable/disable.
- `src/services.rs` — Win32 SCM service list + start / stop / restart operations.
- `src/win32/` — low-level RAII & syscall wrappers:
  - `handle.rs` — RAII wrappers (`OwnedHandle`, `OwnedRegKey`, `OwnedScHandle`, `OwnedGdiObject`, `OwnedHIcon`, `OwnedLocalAlloc`).
  - `ntapi.rs` — dynamically resolved `ntdll.dll` exports & x64 ABI structs (`SystemProcessInformation`, `SystemExtendedHandleInformation`).
  - `privilege.rs` — elevation status, `SeDebugPrivilege`, UAC self-relaunch, IME-safe main window finder.
  - `strings.rs` — UTF-16 helpers & `DosDeviceMapper` (`\Device\HarddiskVolumeN` -> drive letters).
  - `tray.rs` — Win32 notification-area tray icon + popup menu controller over `flume` channel.
- `src/telemetry/` — live hardware metrics:
  - `live.rs` — applies initial `CollectorDemand` before the first poll, orchestrates collectors and updates 60 s rolling history buffers.
  - `ring_buffer.rs` — fixed-capacity `RingBuffer<f32>` history storage.
  - `cpu.rs` — total & per-logical-core usage, kernel/user/DPC/IRQ, clock, uptime, handle/thread totals.
  - `memory.rs` — physical RAM, commit, standby/cached/free (`SystemMemoryListInformation`), paged/non-paged pools.
  - `disk.rs` — English PDH physical disk counters (`% Disk Time`, throughput, latency, queue) + logical volumes.
  - `network.rs` — `GetIfTable2` per-adapter & aggregate RX/TX throughput and link speeds.
  - `gpu.rs` — DXGI adapters (distinct-LUID deduplication, VRAM) + PDH GPU engines + per-PID GPU%.
- `src/process/` — process collection, search, sorting, metadata, and control:
  - `types.rs` — `ProcessInfo` (`Arc<str>` name & interned username), `ProcessKey`, `ProcessCategory`, `ProcessStatus`, `ProcessPriority`, `IconImage`.
  - `collector.rs` — `SystemProcessInformation`, cycle-time CPU & disk I/O deltas, staggered EcoQoS checks (one cached group per second at most), idle shrink.
  - `view.rs` — flat, grouped (`Apps`/`Background`/`Windows`), and PPID-tree builders.
  - `search.rs` — fuzzy search (`nucleo-matcher`) over name, PID, description, path.
  - `metadata/` — async `ProcessMetadataCache` & bounded lazy `GlobalLazyIconCache`:
    - `mod.rs` — cache structs, bounded LRU icon store (`MAX_CACHED_ICONS = 64`), global lazy icon service.
    - `win32_info.rs` — shares one short-lived process handle for path, username and elevation queries. Also reads file version info.
    - `shell_icon.rs` — COM-free small-icon RGBA extraction (`PrivateExtractIconsW`).
    - `tests.rs` — metadata & lazy icon unit tests.
  - `actions/` — process control & shell operations:
    - `lifecycle.rs` — kill, kill-tree, suspend, resume, restart process, Explorer restart.
    - `scheduling.rs` — priority class, CPU affinity mask, Efficiency Mode (EcoQoS).
    - `shell.rs` — open file location (custom file managers), file properties, Run task, topmost, VirusTotal/SHA256.
    - `tests.rs` — lifecycle & action unit tests.
- `src/inspector/` — deep per-PID & handle/memory diagnostics:
  - `peb.rs` — x64 native & 32-bit WoW64 PEB reader (command line, `cwd`, image path, env vars).
  - `token.rs` — owner SID, Integrity Level, UAC elevation type, AppContainer, privileges.
  - `threads.rs` — per-PID thread enumeration, live CPU deltas, `module+offset` start address, suspend/resume/terminate.
  - `modules.rs` — loaded DLL enumeration + cached on-demand `WinVerifyTrust` Authenticode / `.cat` verification.
  - `network.rs` — IPv4/IPv6 TCP & UDP sockets (`GetExtendedTcpTable`/`UdpTable`) + `:PORT` parser.
  - `memory_map.rs` — `VirtualQueryEx` region walker, `RWX` / unbacked exec flags, cached mapped paths.
  - `minidump.rs` — dynamic System32 `dbghelp.dll` `MiniDumpWriteDump` (Mini/Full `.dmp`).
  - `handles/` — `NtQueryObject`-safe handle enumeration & lock scan:
    - `mod.rs` — `HandleInfo`, `HandleScanResult`, `FileLockerInfo`, type-index cache.
    - `object_name.rs` — timeout-isolated `NtQueryObject` workers + `CancelSynchronousIo` hang guard.
    - `enumerate.rs` — cancellable per-PID `SystemExtendedHandleInformation` scan, duplicating only handles that need additional queries.
    - `file_locks.rs` — Restart Manager + NT handle scan ("Who locks this file?") + 8.3/NT-to-DOS matching.
    - `tests.rs` — handle & file-lock unit tests.
- `src/ifeo/` — HKLM IFEO `taskmgr.exe` replacement & recovery:
  - `mod.rs` — `IfeoStatus`, `EscapeHatchTier`, IFEO CLI flag stripping.
  - `registry.rs` — read/query/enable/restore/disable IFEO `Debugger` value.
  - `escape_hatch.rs` — RAII `IfeoUnhookGuard`, 3-tier Escape Hatch, panic-proof `emergency_unhook_ifeo_on_failure`.
  - `tests.rs` — IFEO parsing & registry classification tests.
- `src/service_ipc/` — helper-service wire protocol & SCM lifecycle:
  - `mod.rs` — pipe name, timeouts, structured error codes.
  - `protocol.rs` — `ServiceRequest`, `ServiceResponse`, length-framed JSON codecs.
  - `client.rs` — bounded overlapped `ServiceClient`.
  - `scm.rs` — `ServiceState`, `ServiceInfo`, install/start/stop/uninstall `rustmgr-svc`.
  - `tests.rs` — framing & roundtrip tests.
- `src/single_instance/` — per-session single instance:
  - `mod.rs` — `SingleInstanceGuard`, `IpcCommand`, session pipe naming (`flume` receiver).
  - `security.rs` — same-user Medium-IL SDDL DACL (`SameUserSecurityAttributes`).
  - `pipe.rs` — overlapped IPC server loop & client command forwarding.
  - `tests.rs` — DACL, burst handoff & pipe tests.
- `examples/bench.rs` — telemetry microbenchmark (`cargo run --release -p sys-core --example bench`).
- `examples/footprint_audit.rs` — memory/thread/handle-type footprint diagnostic (`cargo run --release -p sys-core --example footprint_audit`).

## 2. `crates/service/` — Optional Privileged Helper Service (`rustmgr-svc.exe`)
- `src/main.rs` — CLI entry (`--console` debug mode vs Windows SCM dispatch).
- `src/scm.rs` — `SERVICE_WIN32_OWN_PROCESS` control handler and `ShutdownSignal` Win32 event.
- `src/security.rs` — fail-closed SDDL DACL, caller PID/IL/non-AppContainer/sibling-exe verification, critical-process guard.
- `src/handlers.rs` — authorized `ServiceRequest` dispatcher (process actions, PEB/Token inspection, IFEO toggle/lease).
- `src/server/` — public exports (`mod.rs`), overlapped `ServiceServer` loop (`pipe.rs`), bounded 5 s `IfeoWatchdog` (`watchdog.rs`), mock tests (`tests.rs`).

## 3. `crates/app/` — GPUI Desktop Frontend (`rustmgr.exe`)
- `src/main.rs`, `build.rs` — panic/GPU failover, headless/escape-hatch CLI trampolines, single instance, window boot, `.ico`/manifest.
- `src/assets.rs` — embedded `Inter` & `JetBrains Mono` fonts, `rustmgr_40.png`, custom SVG `AppIcon` enum.
- `src/icons.rs` — bounded LRU GPU `IconCache` (`MAX_CACHED_ICONS = 64`, content-hash keyed, `clear()` via `window.drop_image`).
- `src/format.rs`, `src/export.rs` — byte/rate/percent/uptime formatters; CSV & JSON table exporters.
- `src/i18n/` — `Language`, `Strings`, `tr()`, enum label helpers (`mod.rs`), static string tables `en.rs` and `ru.rs`.
- `src/theme/` — `ThemeStyle`, `ColorMode`, `ThemePalette` (`mod.rs`), 4 palettes (`palettes.rs`), `AppPreferences` & proportional `ProcessColumnWidths` (`prefs.rs`), `TypeScale`/`Space` tokens (`tokens.rs`), `tests.rs`.
- `src/process_model/` — `ProcessDisplayRow`, sorts & filters (`mod.rs`), grouping/tree projection (`projection.rs`), row anchoring (`anchoring.rs`), `tests.rs`.
- `src/components/`:
  - `controls.rs` — pixel-exact `action_btn`, `icon_btn`, `status_dot_label`, `segmented_control` (`CONTROL_HEIGHT = 28`, `ICON_BTN_COMPACT = 26`).
  - `charts.rs` — smooth C1-continuous oscilloscope `area_chart` & `sparkline` canvas painters.
  - `ellipsis.rs` — UTF-8 / Cyrillic-safe `ellipsis_text` & `ellipsis_text_with_suffix` (avoids GPUI 0.2.2 DirectWrite panic).
- `src/app/` — root `RustMgrApp` view entity & domain controllers:
  - `mod.rs` — `actions!(rustmgr, [...])`, `bind_app_keys`, `RustMgrApp`, `EarlyStartupHandles` (zero startup COM/SCM probe), minimize/restore reclamation, direct `flume::recv_async()` IPC.
  - `launch.rs` — CLI flags, `HeadlessCommand`, `HelperServiceOp`, `ActiveTab`, `LaunchOptions`, elevation relaunch args.
  - `types.rs` — UI state enums (`PerfResource`, `InspectorTab`, `LoadState`, `InspectorState` with `release_all_payloads`, `PerfChartCache`, `SystemIntegrationSnapshot`).
  - `animation.rs` — `ScrollTarget`, `SmoothScrollState`, `ScalarAnim`, snapshot diff/flashes, frame pacing, smooth wheel math.
  - `tray.rs` — `format_tray_tooltip`, Win32 tray menu sync, direct `flume::recv_async()` event loop.
  - `prefs_ctrl.rs` — sorting, filters, columns, `compute_collector_demand` / `sync_collector_demand`, tab-switch cache & working-set reclamation.
  - `inspector_ctrl.rs` — async loaders, coalesced handle scans cancelled on invalidation, module signature checks, thread actions, File Lock Finder scan/kill.
  - `process_actions.rs` — toasts, kill/kill-tree/suspend/Eco/priority/affinity/restart/dump/properties/VirusTotal/Run Task dialogs.
  - `extra_actions.rs` — Startup toggle, Service start/stop/restart, jump-to-details, CSV/JSON table export.
  - `system_integration.rs` — UAC elevation, IFEO enable/disable, `rustmgr-svc` SCM actions, transparent `retry_via_service`.
  - `keyboard.rs` — shortcut handlers, `Ctrl`-freeze check, `step_selectable_index` keyboard navigation.
  - `render.rs` — 28px operational footer, `Focusable`, root `Render::render` shell & animation loop.
  - `tests.rs` — all `app` unit tests.
- `src/views/` — pure GPUI view builders:
  - `titlebar.rs` — integrated caption bar, `titlebar_interactive` (`.occlude()` + drag-stop), `20px` icon over `48px` seam.
  - `sidebar.rs` — collapsible `228px <-> 48px` nav rail, live CPU/RAM/GPU mini-meters, Settings button.
  - `processes/` — `mod.rs` (table + inspector split), `toolbar.rs` (`ToolbarLayoutMode`), `table_header.rs`, `rows.rs`, `process_row.rs`, `less_details.rs`, `menus.rs`, `dialogs.rs`, `tests.rs`.
  - `inspector/` — `mod.rs`, `common.rs`, `overview.rs`, `peb_token.rs`, `threads.rs`, `modules.rs`, `network.rs`, `handles.rs`, `memory.rs`, `file_lock.rs`, `tests.rs`.
  - `performance/` — `mod.rs`, `rail.rs`, `split.rs` (Split View pane), `cpu.rs`, `memory.rs`, `disk.rs`, `network.rs`, `gpu.rs`, `widgets.rs`, `summary.rs`, `tests.rs`.
  - `extra_tabs/` — `mod.rs`, `common.rs`, `app_history.rs`, `startup.rs`, `users.rs`, `details.rs`, `services.rs`.
  - `settings/` — `mod.rs`, `common.rs`, `system_integration.rs`, `preview.rs`, `shortcuts.rs`, `tests.rs`.

## 4. Docs, Packaging, Scripts & Vendor
- `README.md`, `PRODUCT.md`, `ROADMAP.md`, `docs/ROADMAP.md`, `docs/DESIGN_PRINCIPLES.md` — specs, tokens, `v1.2.0`/`v1.3.0` roadmap.
- `packaging/` (`nsis/rustmgr.nsi`, `scoop/rustmgr.json`, `winget/`), `scripts/` (`bench.ps1`, `bench_tabs.ps1`, `generate_manifests.ps1`, `record_split_gif.ps1`), `.github/workflows/`.
- `vendor/gpui/` — vendored GPUI 0.2.2 with VSync/DXGI fixes. **Read-only unless explicitly requested.**

## Quick "Where to Edit" Lookup
- **Titlebar buttons / drag / app icon**: `crates/app/src/views/titlebar.rs`, `crates/app/src/components/controls.rs`
- **Processes toolbar / headers / rows / menus / dialogs**: `crates/app/src/views/processes/`
- **Processes grouping / sorting / tree / pin stability**: `crates/app/src/process_model/`
- **Performance charts & device tabs**: `crates/app/src/views/performance/`, `crates/app/src/components/charts.rs`
- **Deep Inspector UI / async loaders**: `crates/app/src/views/inspector/`, `crates/app/src/app/inspector_ctrl.rs`
- **Startup / Services / Users / Details / App History**: `crates/app/src/views/extra_tabs/`, `crates/app/src/app/extra_actions.rs`
- **Themes / fonts / spacing tokens**: `crates/app/src/theme/`, `docs/DESIGN_PRINCIPLES.md`
- **Translations (EN / RU)**: `crates/app/src/i18n/`
- **Win32 telemetry / handles / IFEO / IPC**: `crates/sys-core/src/{telemetry,inspector,ifeo,service_ipc}/`
- **Helper service (`rustmgr-svc`)**: `crates/service/src/`
