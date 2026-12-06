# Roadmap

> Detailed phase-by-phase plan and architectural invariants live in [docs/ROADMAP.md](docs/ROADMAP.md).

## Done

- [x] **Phase 0 — Core Foundation**: Lock-free snapshot polling (`ArcSwap`), pause / resume, cross-IL single instance (mutex + overlapped named pipe IPC), native Task Manager launch (`Ctrl+Shift+M`, `Shift` at startup, `--native-taskmgr`), crash log on panic / GPU init failure
- [x] **Phase 1 — Process Engine**: `NtQuerySystemInformation`, CPU / memory / disk / GPU per process, metadata and icon cache, flat / grouped / PPID-tree views, fuzzy search, full process actions (kill, kill tree, suspend / resume, priority, affinity, EcoQoS, open file location, explorer restart)
- [x] **Phase 2 — System Telemetry**: CPU (overall + per core), memory, disks (PDH), network (`GetIfTable2`), GPU (DXGI + PDH), 60 s history and smooth oscilloscope charts
- [x] **Phase 5 — Desktop UI & Extended Tabs**: GPUI frontend (`Processes`, `Performance`, `App history`, `Startup apps`, `Users`, `Details`, `Services`, `Settings`), Startup enable / disable, Windows Services start / stop / restart, Themes (Strict UI, Task Manager+; Dark / Light), English and Russian
- [x] **Phase 3 — Deep Process Inspector ("Process Hacker DNA")**:
  - [x] PEB reader (64-bit native & 32-bit WoW64): full command line, working directory (`cwd`), environment variables
  - [x] Security token inspection: owner / SID, Integrity Level, UAC elevation status & type, AppContainer status, privileges list
  - [x] Threads: per-PID enumeration (TID, live CPU%, kernel wait state & reason, Win32 start address resolved to `module+offset`) + thread actions (`Suspend`, `Resume`, `Terminate`)
  - [x] Loaded modules (DLLs): module list with cached off-UI digital signature verification (`WinVerifyTrust` Authenticode + Windows Catalog `.cat`)
  - [x] Network sockets & port search: IPv4 / IPv6 TCP & UDP sockets per PID + `:PORT` / `port:PORT` search in the Processes search bar
  - [x] Open handles & "Who locks this file?": hang-proof `SystemExtendedHandleInformation` + bounded timeout / `CancelSynchronousIo` on `NtQueryObject`, NT-to-DOS paths, and file-lock finder (Restart Manager + handle scan, `Ctrl+Shift+L`)
  - [x] UAC elevation & Admin badge: one-click UAC elevation button in the titlebar & inspector notices, Admin status badge, and safe cross-IL single-instance handoff
- [x] **Phase 4 — IFEO `taskmgr.exe` Replacement & Optional Helper Service**:
  - [x] Reversible IFEO mode: optional `taskmgr.exe` (`Ctrl+Shift+Esc` / `Ctrl+Alt+Del`) replacement under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` with clean stripping of Windows-injected `taskmgr.exe` / `/4` / `/7` arguments
  - [x] 3-tier Native Task Manager Escape Hatch (`Ctrl+Shift+M`, `Shift` at startup without false-triggering `Ctrl+Shift+Esc`, `--native-taskmgr`): atomic RAII `IfeoUnhookGuard` or `rustmgr-svc` timed watchdog preserving native `autoElevate` / `uiAccess`, `DEBUG_ONLY_THIS_PROCESS` bypass, and elevated `--native-taskmgr` trampoline — plus automatic IFEO rollback on panic or GPU-init failure
  - [x] Optional Windows helper service (`crates/service` -> `rustmgr-svc.exe`, plus `--console` debug mode): hardened Named Pipe (`\\.\pipe\rustmgr_svc_v1`) with `PIPE_REJECT_REMOTE_CLIENTS`, fail-closed SDDL DACL + Medium-IL mandatory label, per-connection sibling `rustmgr.exe` verification, critical system process guard, and bounded 5 s unhook watchdog
  - [x] Settings UI & transparent fallback: **System Integration** section in `Settings -> System`, headless elevated CLI trampolines (`--enable-ifeo`, `--disable-ifeo`, `--install-service`, `--start-service`, `--stop-service`, `--uninstall-service`), `Service` / `Сервис` titlebar pill, and transparent off-UI `ServiceClient` fallback on `AccessDenied` for elevated process actions & PEB/Token inspection (full EN/RU i18n, 4 themes)

## Planned

- [ ] **Phase 6 — Diagnostics, Verification & Distribution**:
  - [ ] Memory map view (`VirtualQueryEx`) and process minidumps (`.dmp`)
  - [ ] High-DPI (125% / 150% / 200%) and multi-GPU verification
  - [ ] Signed releases, MSI/NSIS installer, `winget` / `scoop` manifests
