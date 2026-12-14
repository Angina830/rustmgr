# Roadmap

> Detailed phase-by-phase plan and architectural invariants live in [docs/ROADMAP.md](docs/ROADMAP.md).
> **All 7 planned roadmap phases are shipped (`7 / 7`).**

## Done

- [x] **Phase 0 — Core Foundation**: Lock-free snapshot polling (`ArcSwap`), pause / resume, cross-IL single instance (mutex + overlapped named pipe IPC), native Task Manager launch (`Ctrl+Shift+M`, `Shift` at startup, `--native-taskmgr`), crash log & automatic native `taskmgr.exe` failover on panic / GPU-init failure
- [x] **Phase 1 — Process Engine**: `NtQuerySystemInformation`, CPU / memory / disk / GPU per process, lazy visible-row icon & metadata cache (`MAX_CACHED_ICONS = 192`), flat / grouped / PPID-tree views, fuzzy search, full process actions (kill, kill tree, suspend / resume, priority, affinity, EcoQoS, open file location, explorer restart)
- [x] **Phase 2 — System Telemetry**: CPU (overall + per core), memory, disks (PDH), network (`GetIfTable2`), GPU (DXGI + PDH), 60 s history and smooth oscilloscope charts
- [x] **Phase 5 — Desktop UI & Extended Tabs**: GPUI frontend (`Processes`, `Performance`, `App history`, `Startup apps`, `Users`, `Details`, `Services`, `Settings`), Startup enable / disable, Windows Services start / stop / restart, smooth wheel scrolling across all views, Themes (Strict UI, Task Manager+; Dark / Light), English and Russian
- [x] **Phase 3 — Deep Process Inspector ("Process Hacker DNA")**:
  - [x] PEB reader (64-bit native & 32-bit WoW64): full command line, working directory (`cwd`), environment variables
  - [x] Security token inspection: owner / SID, Integrity Level, UAC elevation status & type, AppContainer status, privileges list
  - [x] Threads: per-PID enumeration (TID, live CPU%, kernel wait state & reason, Win32 start address resolved to `module+offset`) + thread actions (`Suspend`, `Resume`, `Terminate`)
  - [x] Loaded modules (DLLs): module list with cached on-demand off-UI digital signature verification (`WinVerifyTrust` Authenticode + Windows Catalog `.cat`)
  - [x] Network sockets & port search: IPv4 / IPv6 TCP & UDP sockets per PID + `:PORT` / `port:PORT` search in the Processes search bar
  - [x] Open handles & "Who locks this file?": hang-proof `SystemExtendedHandleInformation` + bounded timeout / `CancelSynchronousIo` on `NtQueryObject`, NT-to-DOS paths, and file-lock finder (Restart Manager + handle scan, `Ctrl+Shift+L`)
  - [x] UAC elevation & Admin badge: one-click UAC elevation button in the titlebar & inspector notices, Admin status badge, and safe cross-IL single-instance handoff
- [x] **Phase 4 — IFEO `taskmgr.exe` Replacement & Optional Helper Service**:
  - [x] Reversible IFEO mode: optional `taskmgr.exe` (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) replacement under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` with clean stripping of Windows-injected `taskmgr.exe` / `/4` / `/7` arguments
  - [x] 3-tier Native Task Manager Escape Hatch (`Ctrl+Shift+M`, `Shift` at startup without false-triggering `Ctrl+Shift+Esc`, `--native-taskmgr`): atomic RAII `IfeoUnhookGuard` or `rustmgr-svc` timed watchdog preserving native `autoElevate` / `uiAccess`, `DEBUG_ONLY_THIS_PROCESS` bypass, and elevated `--native-taskmgr` trampoline — plus automatic IFEO rollback on panic or GPU-init failure
  - [x] Optional Windows helper service (`crates/service` -> `rustmgr-svc.exe`, plus `--console` debug mode): hardened Named Pipe (`\\.\pipe\rustmgr_svc_v1`) with `PIPE_REJECT_REMOTE_CLIENTS`, fail-closed SDDL DACL + Medium-IL mandatory label, per-connection sibling `rustmgr.exe` verification, critical system process guard, and bounded 5 s unhook watchdog
  - [x] Settings UI & transparent fallback: **System Integration** section in `Settings -> System`, headless elevated CLI trampolines (`--enable-ifeo`, `--disable-ifeo`, `--install-service`, `--start-service`, `--stop-service`, `--uninstall-service`), `Service` / `Сервис` titlebar pill, and transparent off-UI `ServiceClient` fallback on `AccessDenied` for elevated process actions & PEB/Token inspection (full EN/RU i18n, 4 themes)
- [x] **Phase 6 — Diagnostics, RAM Optimization, Verification & Distribution**:
  - [x] Virtual Memory Map (`VirtualQueryEx`): 6th Inspector tab (`Memory`) with Committed / Private / Image / Mapped totals, `RWX` & unbacked executable highlighting, category filter pills, cached `K32GetMappedFileNameW` NT-to-DOS resolution, and click-to-copy
  - [x] Process Minidump export (`.dmp`): Mini & Full dumps via dynamically loaded System32 `dbghelp.dll` (`MiniDumpWriteDump` + RAII `FreeLibrary`), available from process context menus and Inspector `Overview`
  - [x] RAM optimization & Eco 1 FPS mode: `uniform_list` virtualization across all Inspector list tabs (`Threads`, `Modules`, `Network`, `Handles`, `Memory`), single-pass PID handle filtering, on-demand DLL signature verification, payload reclamation on close/tab switch, lazy visible-row icon extraction with bounded LRU GPU `IconCache` (192), smooth wheel scrolling across all views, and **Eco 1 FPS charts** switch in `Settings -> Telemetry`
  - [x] High-DPI (125%–200%), Multi-GPU & GPU/DirectX failover hardening: responsive layout down to `860×460` (`1080p @ 200% DPI`), distinct-LUID multi-GPU DXGI/PDH attribution tests, and strengthened GPU/DirectX failure failover (always auto-launches native `taskmgr.exe` + localized zero-GPU `MessageBoxW` with `crash.log` path on `open_window` failure, plus automatic native fallback on GPU/DirectX panics)
  - [x] Distribution & Release CI: safe 64-bit NSIS installer (`packaging/nsis/rustmgr.nsi`, auto-unhooks IFEO & `rustmgr-svc` before uninstall, `/S` silent mode), Scoop (`packaging/scoop/rustmgr.json`) & validated WinGet v1.6.0 (`packaging/winget/`) manifests, `scripts/generate_manifests.ps1`, and `.github/workflows/release.yml` with portable ZIP, `SHA256SUMS.txt`, GitHub Artifact Attestations, and SignPath Foundation code signing integration

- [x] **v1.2.0 — UI Polish & Split View**:
  - [x] Unified `TypeScale` & `Space` design tokens ([docs/DESIGN_PRINCIPLES.md](docs/DESIGN_PRINCIPLES.md), `crates/app/src/theme/tokens.rs`) applied across all views and components (zero half-pixel sizes or off-scale steps)
  - [x] Proportional `ProcessColumnWidths` scaling to viewport width + EN/RU header-safe minimums across `Processes` and secondary tabs (`Details`, `App History`, `Services`)
  - [x] Optional Split View (`Processes` left + compact `Performance` right, `Ctrl+\` / toolbar toggle / Settings switch, auto-hides `< 1100 px`, temporary Inspector override when inspecting a process)
- [x] **v1.2.1 — Resizable & Auto-Expanding Split View**:
  - [x] Draggable vertical Split View sash (`300..=760 px` persisted `split_pane_width`, double-click reset) plus automatic display-aware window width expand/restore when toggling Split View on narrow windows

## Planned Releases

### `v1.3.0` — Low-RAM & Resource Footprint (`~35 MB` RAM target)
- Deep memory profiling separating Direct3D11/DXGI runtime overhead, GPUI glyph/sprite atlas & swap-chain surfaces, and Rust heap (`Working Set` vs `Private Bytes`, aiming down from ~71–82 MB WS / ~78–91 MB Private toward `~35 MB`)
- GPUI atlas & surface memory budgeting plus aggressive buffer/texture reclamation when minimized or switching tabs
- Compact process/telemetry snapshot & history storage, buffer pooling, and lazy initialization of secondary tab caches
- Handle count reduction (auditing and cutting idle handle count from ~1,350 toward `< 600`)

## Future Ideas (Post-1.0)

- Live ETW per-process network & disk I/O kernel tracing
- Custom plugin / script hooks & portable profile export
