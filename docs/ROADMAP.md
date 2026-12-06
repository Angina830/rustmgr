# rustmgr — Master Roadmap

> Canonical phase-by-phase roadmap and architectural invariants for `rustmgr`.
> Kept in sync with [../ROADMAP.md](../ROADMAP.md).

## Architectural Invariants (Never Regress)

1. **Zero UI-thread blocking**: Every Win32 / NTAPI / PDH / DXGI / WinVerifyTrust / Restart Manager / Registry / SCM / IPC / `ShellExecuteExW` call runs on a background thread (`TelemetryPoller` via `ArcSwap<SystemSnapshot>` or `cx.background_executor()`).
2. **UTF-8 / Cyrillic text safety (GPUI 0.2.2)**: Never call `.truncate()`, `.text_ellipsis()`, or `.line_clamp(1)` on GPUI text containers (upstream GPUI 0.2.2 `TextLayout::layout` DirectWrite bug slices multi-byte Cyrillic UTF-8 mid-character). Always use `components::ellipsis::ellipsis_text` / `ellipsis_text_with_suffix`.
3. **Hang-proof NTAPI inspection**:
   - Never call `GetWindowTextW` / `GetWindowTextLengthW` on foreign windows (can deadlock on hung/suspended UI threads).
   - Never call `NtQueryObject(ObjectNameInformation)` without a bounded timeout + `CancelSynchronousIo` isolation (synchronous named pipes can block indefinitely in kernel mode).
4. **Full theme & i18n parity**: Every new UI surface supports **Strict UI** and **Task Manager+** in both **Dark** and **Light** modes, plus **English (EN)** and **Russian (RU)** localization.
5. **Graceful access-denied handling**: Protected processes (`MsMpEng.exe`, `System`, `Registry`, `csrss.exe`, elevated apps) degrade cleanly with clear status notices and zero panics/hangs.
6. **Zero handle leaks**: All Win32 / NT / SCM / Registry / GDI / `LocalAlloc` resources use RAII wrappers (`OwnedHandle`, `OwnedRegKey`, `OwnedScHandle`, `OwnedLocalAlloc`, etc.).
7. **Safe IFEO & zero-LPE privilege boundary**: Never strand the user without Task Manager (3-tier Escape Hatch + RAII `Drop` restore + crash/GPU auto-unhook + bounded 5 s server watchdog); `rustmgr-svc` enforces fail-closed SDDL, `PIPE_REJECT_REMOTE_CLIENTS`, per-connection sibling `rustmgr.exe` verification, no arbitrary debugger paths, and critical system process protection.

---

## Phase 0 — Core Foundation & Reliability ✅
- [x] Cargo workspace (`crates/sys-core` zero-GUI engine, `crates/service` optional helper service, `crates/app` GPUI desktop frontend), pinned `stable-x86_64-pc-windows-msvc` toolchain
- [x] Lock-free snapshot transport (`ArcSwap<SystemSnapshot>`), `TelemetryPoller` with pause / resume / explicit refresh / configurable interval
- [x] Cross-IL single-instance guard (named mutex + overlapped named pipe activation IPC forwarding args/tabs across Medium/High IL)
- [x] Escape hatch & crash failover (`Ctrl+Shift+M`, `Shift` held at startup, `--native-taskmgr`, panic & GPU-init failure crash logs in `%LOCALAPPDATA%\rustmgr\crash.log`)

## Phase 1 — Process Engine & Views ✅
- [x] Single-syscall `NtQuerySystemInformation(SystemProcessInformation)` collector with cycle-time CPU%, delta disk I/O, RAM/commit/working set, suspended & EcoQoS detection
- [x] Asynchronous metadata & RGBA shell-icon cache (`ProcessMetadataCache`, deduplicated by exe path & content hash, off-polling thread)
- [x] Flat, Grouped (Apps / Background / Windows), PPID-Tree, and Less-Details views with "keep selected process in place" row anchoring
- [x] Fuzzy process search powered by `nucleo-matcher` (name, PID, description, path)
- [x] Process actions: End Task, End Process Tree (suspend subtree -> terminate bottom-up), Suspend / Resume (`NtSuspendProcess`/`NtResumeProcess`), Priority, CPU Affinity dialog, Efficiency Mode (EcoQoS), Open File Location (respects custom default file manager), safe `explorer.exe` Restart, Run New Task dialog

## Phase 2 — System Telemetry & Performance Dashboard ✅
- [x] CPU telemetry: total + per-logical-core usage, kernel/user/DPC/IRQ, clock speed, uptime, process/thread/handle counts
- [x] Memory telemetry: physical in-use/available, commit, cached/standby/free (`SystemMemoryListInformation`), paged & non-paged pools
- [x] Disk telemetry: English PDH physical disk counters (`% Disk Time`, read/write throughput, response time, queue length) + logical volume capacities
- [x] Network telemetry: `GetIfTable2` per-adapter & total receive/send throughput, link speed, connected state
- [x] GPU telemetry: DXGI adapter enumeration (dedicated/shared VRAM) + PDH GPU engine counters (3D, Copy, Video Decode/Encode, Compute) + per-process GPU%
- [x] Rolling 60-second history ring buffers + smooth C1-continuous oscilloscope charts

## Phase 5 — Extended Task Manager Tabs & Desktop Polish ✅
- [x] GPUI + `gpui-component` desktop frontend (`Processes`, `Performance`, `App history`, `Startup apps`, `Users`, `Details`, `Services`, `Settings`)
- [x] Startup apps enumeration + enable / disable (`StartupApproved` registry & Startup folders)
- [x] Windows Services enumeration + Start / Stop / Restart + "Go to details"
- [x] App History session cumulative CPU / Disk / Peak RAM tracker with metadata-merge deduplication
- [x] Users tab (grouped by account/session) and Details flat table
- [x] Multi-theme system (Strict UI & Task Manager+, Dark & Light), English & Russian localization, custom `EllipsisText`, resizable columns, smooth motion & wheel scrolling, Always on Top, benchmarks & CI

## Phase 3 — "Process Hacker DNA" Deep Process Inspector ✅
- [x] **PEB reader** (`sys_core::inspector::peb`): 64-bit native & 32-bit WoW64 PEB reading — full command line, current working directory (`cwd`), image path, and environment variables
- [x] **Security token inspection** (`sys_core::inspector::token`): owner account & SID, Integrity Level (Untrusted / Low / Medium / Medium+ / High / System / Protected), elevation status & type, AppContainer status & SID, privileges list (enabled/default/disabled)
- [x] **Threads** (`sys_core::inspector::threads`): per-PID thread enumeration (TID, live per-thread CPU%, kernel state & wait reason, Win32 start address resolved to `module+offset`, priority, context switches) + thread actions (`Suspend`, `Resume`, `Terminate`)
- [x] **Loaded modules (DLLs)** (`sys_core::inspector::modules`): module enumeration (name, full path, base address, size) + cached off-UI digital signature verification (`WinVerifyTrust` embedded Authenticode + Windows Catalog `.cat` verification with signer CN)
- [x] **Network sockets & port search** (`sys_core::inspector::network`): per-PID TCP/UDP IPv4 + IPv6 sockets (`GetExtendedTcpTable` / `GetExtendedUdpTable`) + `:PORT` / `port:PORT` search in the Processes search bar
- [x] **Open handles & "Who locks this file?"** (`sys_core::inspector::handles`): `NtQuerySystemInformation(SystemExtendedHandleInformation)` with hang-proof bounded timeout + `CancelSynchronousIo` on `NtQueryObject` + NT-to-DOS path translation + "Who locks this file?" tool (Restart Manager + handle scan)
- [x] **GPUI UI integration & UAC workflow** (`crates/app`): tabbed Process Inspector drawer (`Overview` with PEB & Token, `Threads`, `Modules`, `Network`, `Handles`) + "Who locks this file?" dialog (`Ctrl+Shift+L` & toolbar button) + `:PORT` search badges + one-click UAC elevation button, Admin badge & safe cross-IL single-instance handoff (full EN/RU i18n, 4 themes, `EllipsisText`, strictly off-UI)

## Phase 4 — IFEO `taskmgr.exe` Replacement & Optional Helper Service ✅
- [x] **Reversible IFEO mode** (`sys_core::ifeo`): optional registration under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` (`Debugger` = `"<rustmgr.exe>" --ifeo-launched`) intercepting `Ctrl+Shift+Esc` and `Ctrl+Alt+Del`, safe ownership checks so third-party debuggers aren't unexpectedly clobbered, and clean stripping of Windows-injected `taskmgr.exe` / `/4` / `/7` arguments
- [x] **3-tier Native Task Manager Escape Hatch & failover** (`sys_core::ifeo`, `sys_core::failover`): serialized escape hatch via `Ctrl+Shift+M`, `Shift` held at startup (without false-triggering `Ctrl+Shift+Esc`), or `--native-taskmgr` — **Tier 1** atomic RAII `IfeoUnhookGuard` (elevated) or `rustmgr-svc` timed watchdog (preserving native `autoElevate` + `uiAccess`), **Tier 2** `CreateProcessW(DEBUG_ONLY_THIS_PROCESS)` + `DebugActiveProcessStop` bypass, **Tier 3** elevated `--native-taskmgr` trampoline; plus automatic IFEO emergency unhook & `crash.log` telemetry on panic or GPU-init failure
- [x] **Optional hardened Windows helper service** (`crates/service` -> `rustmgr-svc.exe`, plus `--console` debug mode & `sys_core::service_ipc`): SCM lifecycle (`SERVICE_WIN32_OWN_PROCESS`, graceful `CancelIoEx` shutdown) serving length-framed JSON over `\\.\pipe\rustmgr_svc_v1` with `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, fail-closed SDDL (`D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)`), per-connection PID + `>= Medium` IL + non-AppContainer + canonical sibling `rustmgr.exe` verification, zero arbitrary-debugger LPE (`EnableIfeo` only registers sibling `rustmgr.exe`), critical Windows system process & self-protection guard, and bounded 5 s server-side unhook watchdog
- [x] **Settings UI, headless CLI trampolines & transparent fallback** (`crates/app`): **System Integration** section under `Settings -> System` (live IFEO & `rustmgr-svc` status badges, Enable/Disable replacement, Install & Start / Start / Stop / Uninstall service, Escape Hatch launcher & safety callout), headless elevated CLI trampolines (`--enable-ifeo`, `--disable-ifeo [--force]`, `--install-service`, `--start-service`, `--stop-service`, `--uninstall-service`), `Service` / `Сервис` titlebar pill when non-elevated and connected, and transparent off-UI `ServiceClient` retry on `AccessDenied` for Kill, Kill Tree, Suspend/Resume, Priority, EcoQoS, File Lock Finder termination, and Deep Process Inspector PEB/Token overview (full EN/RU i18n, 4 themes)

## Phase 6 — Advanced Diagnostics, Verification & Distribution 📋 (Planned)
- [ ] Memory map (`VirtualQueryEx` regions, protection flags, mapped files) and minidump creation (`MiniDumpWriteDump`, `.dmp`)
- [ ] High-DPI (125% / 150% / 200%) and multi-GPU verification
- [ ] Signed releases, MSI/NSIS installer, `winget` and `scoop` manifests
