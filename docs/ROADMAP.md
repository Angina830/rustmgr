# rustmgr — Master Roadmap

> Canonical phase-by-phase roadmap and architectural invariants for `rustmgr`.
> Kept in sync with [../ROADMAP.md](../ROADMAP.md). **All 7 planned roadmap phases are shipped (`7 / 7`).**

## Architectural Invariants (Never Regress)

1. **Zero UI-thread blocking**: Every Win32 / NTAPI / PDH / DXGI / WinVerifyTrust / Restart Manager / `VirtualQueryEx` / `MiniDumpWriteDump` / Registry / SCM / IPC / `ShellExecuteExW` call runs on a background thread (`TelemetryPoller` via `ArcSwap<SystemSnapshot>` or `cx.background_executor()`).
2. **UTF-8 / Cyrillic text safety (GPUI 0.2.2)**: Never call `.truncate()`, `.text_ellipsis()`, or `.line_clamp(1)` on GPUI text containers (upstream GPUI 0.2.2 `TextLayout::layout` DirectWrite bug slices multi-byte Cyrillic UTF-8 mid-character). Always use `components::ellipsis::ellipsis_text` / `ellipsis_text_with_suffix`.
3. **Hang-proof NTAPI inspection**:
   - Never call `GetWindowTextW` / `GetWindowTextLengthW` on foreign windows (can deadlock on hung/suspended UI threads).
   - Never call `NtQueryObject(ObjectNameInformation)` without a bounded timeout + `CancelSynchronousIo` isolation (synchronous named pipes can block indefinitely in kernel mode).
4. **Full theme & i18n parity**: Every new UI surface supports **Strict UI** and **Task Manager+** in both **Dark** and **Light** modes, plus **English (EN)** and **Russian (RU)** localization.
5. **Graceful access-denied handling**: Protected processes (`MsMpEng.exe`, `System`, `Registry`, `csrss.exe`, elevated apps) degrade cleanly with clear status notices and zero panics/hangs.
6. **Zero handle leaks**: All Win32 / NT / SCM / Registry / GDI / `LocalAlloc` / dynamic `HMODULE` (`dbghelp.dll`) resources use RAII wrappers (`OwnedHandle`, `OwnedRegKey`, `OwnedScHandle`, `OwnedLocalAlloc`, etc.).
7. **Safe IFEO & zero-LPE privilege boundary**: Never strand the user without Task Manager (3-tier Escape Hatch + RAII `Drop` restore + crash/GPU auto-unhook + zero-GPU `MessageBoxW` failover + bounded 5 s server watchdog + safe NSIS/Scoop uninstall hooks); `rustmgr-svc` enforces fail-closed SDDL, `PIPE_REJECT_REMOTE_CLIENTS`, per-connection sibling `rustmgr.exe` verification, no arbitrary debugger paths, and critical system process protection.

---

## Phase 0 — Core Foundation & Reliability ✅
- [x] Cargo workspace (`crates/sys-core` zero-GUI engine, `crates/service` optional helper service, `crates/app` GPUI desktop frontend), pinned `stable-x86_64-pc-windows-msvc` toolchain
- [x] Lock-free snapshot transport (`ArcSwap<SystemSnapshot>`), `TelemetryPoller` with pause / resume / explicit refresh / configurable interval
- [x] Cross-IL single-instance guard (named mutex + overlapped named pipe activation IPC forwarding args/tabs across Medium/High IL)
- [x] Escape hatch & crash failover (`Ctrl+Shift+M`, `Shift` held at startup, `--native-taskmgr`, panic & GPU-init failure crash logs in `%LOCALAPPDATA%\rustmgr\crash.log`, always-on native `taskmgr.exe` fallback on GPU/DirectX failures)

## Phase 1 — Process Engine & Views ✅
- [x] Single-syscall `NtQuerySystemInformation(SystemProcessInformation)` collector with cycle-time CPU%, delta disk I/O, RAM/commit/working set, suspended & EcoQoS detection
- [x] Asynchronous metadata & lazy visible-row RGBA shell-icon cache (`ProcessMetadataCache`, deduplicated by exe path & content hash, bounded LRU `MAX_CACHED_ICONS = 192`, off-polling thread)
- [x] Flat, Grouped (Apps / Background / Windows), PPID-Tree, and Less-Details views with "keep selected process in place" row anchoring
- [x] Fuzzy process search powered by `nucleo-matcher` (name, PID, description, path)
- [x] Process actions: End Task, End Process Tree (suspend subtree -> terminate bottom-up), Suspend / Resume (`NtSuspendProcess`/`NtResumeProcess`), Priority, CPU Affinity dialog, Efficiency Mode (EcoQoS), Open File Location (respects custom default file manager), safe `explorer.exe` Restart, Run New Task dialog

## Phase 2 — System Telemetry & Performance Dashboard ✅
- [x] CPU telemetry: total + per-logical-core usage, kernel/user/DPC/IRQ, clock speed, uptime, process/thread/handle counts
- [x] Memory telemetry: physical in-use/available, commit, cached/standby/free (`SystemMemoryListInformation`), paged & non-paged pools
- [x] Disk telemetry: English PDH physical disk counters (`% Disk Time`, read/write throughput, response time, queue length) + logical volume capacities
- [x] Network telemetry: `GetIfTable2` per-adapter & total receive/send throughput, link speed, connected state
- [x] GPU telemetry: DXGI adapter enumeration (dedicated/shared VRAM, distinct-LUID deduplication) + PDH GPU engine counters (3D, Copy, Video Decode/Encode, Compute) + per-process GPU%
- [x] Rolling 60-second history ring buffers + smooth C1-continuous oscilloscope charts

## Phase 5 — Extended Task Manager Tabs & Desktop Polish ✅
- [x] GPUI + `gpui-component` desktop frontend (`Processes`, `Performance`, `App history`, `Startup apps`, `Users`, `Details`, `Services`, `Settings`)
- [x] Startup apps enumeration + enable / disable (`StartupApproved` registry & Startup folders)
- [x] Windows Services enumeration + Start / Stop / Restart + "Go to details"
- [x] App History session cumulative CPU / Disk / Peak RAM tracker with metadata-merge deduplication
- [x] Users tab (grouped by account/session) and Details flat table
- [x] Multi-theme system (Strict UI & Task Manager+, Dark & Light), English & Russian localization, custom `EllipsisText`, resizable columns, smooth motion & wheel scrolling across all views, Always on Top, benchmarks & CI

## Phase 3 — "Process Hacker DNA" Deep Process Inspector ✅
- [x] **PEB reader** (`sys_core::inspector::peb`): 64-bit native & 32-bit WoW64 PEB reading — full command line, current working directory (`cwd`), image path, and environment variables
- [x] **Security token inspection** (`sys_core::inspector::token`): owner account & SID, Integrity Level (Untrusted / Low / Medium / Medium+ / High / System / Protected), elevation status & type, AppContainer status & SID, privileges list (enabled/default/disabled)
- [x] **Threads** (`sys_core::inspector::threads`): per-PID thread enumeration (TID, live per-thread CPU%, kernel state & wait reason, Win32 start address resolved to `module+offset`, priority, context switches) + thread actions (`Suspend`, `Resume`, `Terminate`)
- [x] **Loaded modules (DLLs)** (`sys_core::inspector::modules`): module enumeration (name, full path, base address, size) + cached on-demand off-UI digital signature verification (`WinVerifyTrust` embedded Authenticode + Windows Catalog `.cat` verification with signer CN)
- [x] **Network sockets & port search** (`sys_core::inspector::network`): per-PID TCP/UDP IPv4 + IPv6 sockets (`GetExtendedTcpTable` / `GetExtendedUdpTable`) + `:PORT` / `port:PORT` search in the Processes search bar
- [x] **Open handles & "Who locks this file?"** (`sys_core::inspector::handles`): `NtQuerySystemInformation(SystemExtendedHandleInformation)` with single-pass PID/file-type filtering, hang-proof bounded timeout + `CancelSynchronousIo` on `NtQueryObject`, NT-to-DOS path & 8.3 short-path resolution, and "Who locks this file?" tool (Restart Manager + handle scan)
- [x] **GPUI UI integration & UAC workflow** (`crates/app`): tabbed Process Inspector drawer (`Overview`, `Threads`, `Modules`, `Network`, `Handles`, `Memory`) + "Who locks this file?" dialog (`Ctrl+Shift+L` & toolbar button) + `:PORT` search badges + one-click UAC elevation button, Admin badge & safe cross-IL single-instance handoff (full EN/RU i18n, 4 themes, `EllipsisText`, strictly off-UI)

## Phase 4 — IFEO `taskmgr.exe` Replacement & Optional Helper Service ✅
- [x] **Reversible IFEO mode** (`sys_core::ifeo`): optional registration under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` (`Debugger` = `"<rustmgr.exe>" --ifeo-launched`) intercepting `Ctrl+Shift+Esc` and `Ctrl+Alt+Del`, safe ownership checks so third-party debuggers aren't unexpectedly clobbered, and clean stripping of Windows-injected `taskmgr.exe` / `/4` / `/7` arguments
- [x] **3-tier Native Task Manager Escape Hatch & failover** (`sys_core::ifeo`, `sys_core::failover`): serialized escape hatch via `Ctrl+Shift+M`, `Shift` held at startup (without false-triggering `Ctrl+Shift+Esc`), or `--native-taskmgr` — **Tier 1** atomic RAII `IfeoUnhookGuard` (elevated) or `rustmgr-svc` timed watchdog (preserving native `autoElevate` + `uiAccess`), **Tier 2** `CreateProcessW(DEBUG_ONLY_THIS_PROCESS)` + `DebugActiveProcessStop` bypass, **Tier 3** elevated `--native-taskmgr` trampoline; plus automatic IFEO emergency unhook & `crash.log` telemetry on panic or GPU-init failure
- [x] **Optional hardened Windows helper service** (`crates/service` -> `rustmgr-svc.exe`, plus `--console` debug mode & `sys_core::service_ipc`): SCM lifecycle (`SERVICE_WIN32_OWN_PROCESS`, graceful `CancelIoEx` shutdown) serving length-framed JSON over `\\.\pipe\rustmgr_svc_v1` with `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, fail-closed SDDL (`D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)`), per-connection PID + `>= Medium` IL + non-AppContainer + canonical sibling `rustmgr.exe` verification, zero arbitrary-debugger LPE (`EnableIfeo` only registers sibling `rustmgr.exe`), critical Windows system process & self-protection guard, and bounded 5 s server-side unhook watchdog
- [x] **Settings UI, headless CLI trampolines & transparent fallback** (`crates/app`): **System Integration** section under `Settings -> System` (live IFEO & `rustmgr-svc` status badges, Enable/Disable replacement, Install & Start / Start / Stop / Uninstall service, Escape Hatch launcher & safety callout), headless elevated CLI trampolines (`--enable-ifeo`, `--disable-ifeo [--force]`, `--install-service`, `--start-service`, `--stop-service`, `--uninstall-service`), `Service` / `Сервис` titlebar pill when non-elevated and connected, and transparent off-UI `ServiceClient` retry on `AccessDenied` for Kill, Kill Tree, Suspend/Resume, Priority, EcoQoS, File Lock Finder termination, and Deep Process Inspector PEB/Token overview (full EN/RU i18n, 4 themes)

## Phase 6 — Advanced Diagnostics, RAM Optimization, Verification & Distribution ✅
- [x] **Virtual Memory Map** (`sys_core::inspector::memory_map`, `crates/app`): `VirtualQueryEx` address-space walker with overflow/zero-size/`MAX_MEMORY_REGIONS = 16_384` caps, `K32GetMappedFileNameW` + `DosDeviceMapper::nt_to_dos()` cached by `allocation_base`, `RWX` & unbacked executable classification, and 6th Inspector tab (`Memory`) with summary totals, warning badges, 5 filter pills (`All`, `RWX / Exec`, `Image`, `Private`, `Mapped`), virtualized `uniform_list`, and click-to-copy
- [x] **Process Minidumps (`.dmp`)** (`sys_core::inspector::minidump`, `crates/app`): dynamic System32 `dbghelp.dll` loading via `LoadLibraryW` + RAII `FreeLibrary` (zero static dependency / zero idle RAM), `DumpKind::{Mini, Full}`, safe PID `0`/`4`/self rejection, partial-file cleanup on failure, and **"Create Mini Dump (.dmp)" / "Create Full Dump (.dmp)"** actions in process context menus and Inspector `Overview`
- [x] **RAM optimization, virtualization & Eco 1 FPS charts** (`sys_core::inspector::handles`, `sys_core::process::metadata`, `crates/app`): `uniform_list` virtualization across all Inspector list tabs (`Threads`, `Modules`, `Network`, `Handles`, `Memory`) with smooth wheel scrolling, on-demand `"Verify Signatures"` button in `Modules` (no automatic 10–15 MB catalog load), payload reclamation on Inspector close / tab switch, single-pass PID & file-type handle filtering directly over the NTAPI buffer, lazy visible-row icon extraction with bounded LRU GPU `IconCache` (`192` textures + `window.drop_image`), and persisted **Eco 1 FPS charts** toggle in `Settings -> Telemetry`
- [x] **High-DPI (125%–200%), Multi-GPU & GPU/DirectX failover verification** (`sys_core::telemetry::gpu`, `crates/app`): responsive layouts audited down to `860×460` (`1080p @ 200% DPI`) with `TwoRowUltraCompact` toolbar, responsive Performance rail & Settings columns; distinct-LUID multi-GPU DXGI/PDH attribution & per-PID aggregation unit tests; strengthened GPU/DirectX failover (`open_window` failures always launch native `taskmgr.exe` + localized zero-GPU Win32 `MessageBoxW` with `crash.log` path; GPU/DirectX panics auto-launch native `taskmgr.exe` even outside IFEO)
- [x] **Packaging, manifests & Release CI** (`packaging/`, `scripts/generate_manifests.ps1`, `.github/workflows/release.yml`, `ci.yml`): safe 64-bit NSIS installer (`packaging/nsis/rustmgr.nsi`, `/S` silent mode, opt-in `rustmgr-svc`, uninstaller runs `--disable-ifeo` & `--uninstall-service` before file removal), Scoop manifest (`packaging/scoop/rustmgr.json`, `pre_uninstall` safety hook), WinGet v1.6.0 multi-file manifests (`packaging/winget/`, validated via `winget validate`), automated SHA256/manifest generator, GitHub Release workflow producing portable ZIP + NSIS setup + `SHA256SUMS.txt` + **GitHub Artifact Attestations** (`actions/attest-build-provenance@v2`), and gated **SignPath Foundation** Authenticode code signing integration

- [x] **`v1.2.0` — UI Polish & Split View**:
  - [x] Unified `TypeScale` (`10/11/12/13/15/20 px`) & `Space` (`4/8/12/16/24 px`) design tokens in `crates/app/src/theme/tokens.rs` applied across all views and components
  - [x] Proportional `ProcessColumnWidths::resolve_for_width` + EN/RU header-safe minimums across `Processes` and `Details` / `App History` / `Services`
  - [x] Optional Split View (`Processes` left + compact `Performance` right via `views/performance/split.rs`, `Ctrl+\` & toolbar/Settings toggle, auto-hides `< 1100 px`, Inspector temporarily overrides right slot while open)
- [x] **`v1.2.1` — Resizable & Auto-Expanding Split View**:
  - [x] Interactive vertical drag sash (`split-pane-resizer`, persisted `split_pane_width` in `300..=760 px`, double-click reset) and display-bounded auto-expand/restore on Split View toggle
- [x] **`v1.3.0` — Low-RAM & Resource Footprint (Shipped & Measured)**:
  - [x] Deep memory & handle profiling (`crates/sys-core/examples/footprint_audit.rs` separating Private Bytes, Working Set, thread count, and NT handle types)
  - [x] Visibility-gated `CollectorDemand` (per-tab/column/minimize gating of PDH, DXGI, network, rolling history, and app history), lazy `AppHistory` initialization, COM-free `PrivateExtractIconsW`, `Arc<str>` interned names/usernames, and direct `flume::recv_async()` IPC/tray loops (removing bridge & startup probe threads + MTA COM)
  - [x] GPUI `IconCache` diet (`MAX_CACHED_ICONS = 64`, no source `Arc<IconImage>` retention, `clear()` via `Window::drop_image`), cache/GPU atlas reclamation, and aggressive tab-switch, inspector sub-tab (`release_all_payloads`), and minimize/tray Working Set trim
  - [x] Measured `v1.3.0` footprint & benchmark verification (AMD Ryzen 5 5600 6-Core, 32 GB RAM, Windows 10.0.19045.0, 323 processes):
    - `footprint_audit` (`v1.2.1 -> v1.3.0`): `processes` **87.58 -> 21.40 MB WS** (`61.20 -> 59.94 MB` Private, `1,437 -> 1,331` handles), `performance` **69.47 -> 17.85 MB WS** (`66.85 -> 66.52 MB` Private, `37 -> 34` threads, `1,340 -> 1,331` handles), `minimized` **69.61 -> 20.43 MB WS** at 1.5 s (**2.4 MB WS** at 5 s steady `bench.ps1`, `67.51 -> 67.12 MB` Private, `1,341 -> 1,332` handles)
    - `scripts/bench.ps1` (`v1.3.0` vs `Taskmgr.exe`): Minimized **0.03% CPU / 2.4 MB WS / 65.7 MB Private / 1,314 handles**, Performance (Eco 1 FPS) **0.31% CPU / 20.9 MB WS / 66.6 MB Private / 1,314 handles**, Processes **0.21% CPU / 23.9 MB WS / 60.5 MB Private / 1,316 handles**, Performance (CPU / Per-Core / GPU 20 FPS) **0.65–0.73% CPU / 21.1–22.0 MB WS / 67.0–68.1 MB Private / 1,318 handles** vs `Taskmgr.exe` (**0.13% CPU / 65.2 MB WS / 36.7 MB Private / 777 handles**); cold start **198.6 ms** visible / **209.1 ms** interactive ready (`210.6 ms` p95); 20 s soak @ 250 ms **1,210 -> 1,211** handles (`+1`)
    - Note: `~60–68 MB` Private Bytes and `~1,316` handles reflect the vendored GPUI D3D11/DXGI/DirectWrite runtime floor kept unmodified per project policy (`vendor/gpui/`), while active Working Set (`2.4–23.9 MB`) is ~2.7–3x lower than `Taskmgr.exe` (`65.2 MB` WS)

## Planned Releases

- All planned releases through `v1.3.0` are shipped and verified.

## Future Ideas (Post-1.0)
- Live ETW per-process network & disk I/O kernel tracing
- Custom plugin / script hooks & portable configuration profiles
