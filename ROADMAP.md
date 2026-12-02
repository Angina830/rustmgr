# rustmgr Roadmap

## Phase 0 — Core Foundation & Architecture
- [x] Cargo workspace (`crates/sys-core` with zero GUI dependencies)
- [x] Structured error handling and RAII Win32/NTAPI handle wrappers
- [x] Lock-free immutable snapshot polling architecture (`ArcSwap<SystemSnapshot>`) with pause/resume and repaint callback hook
- [x] Single-instance enforcement (Named Mutex + Named Pipe IPC forwarding)
- [x] Safe Failover hooks (panic crash log + GPU-init failure fallback to native `taskmgr.exe`)

## Phase 1 — Process Engine (Backend)
- [x] Single-syscall process enumeration via `NtQuerySystemInformation(SystemProcessInformation)`
- [x] Per-process CPU%, Private/Working Set/Commit RAM, Disk I/O rates, Suspended & Efficiency Mode status
- [x] Asynchronous metadata cache (executable path, file description/company/version, extracted RGBA icon)
- [x] Flat, Grouped (Apps / Background / Windows), and creation-time-safe PPID Tree views
- [x] High-speed fuzzy search (`nucleo-matcher`)
- [x] Process actions: Kill, Kill Process Tree, Suspend/Resume, Priority, Affinity, Efficiency Mode (EcoQoS), Open File Location

## Phase 2 — Performance Telemetry & History (Backend)
- [x] 60-second generic `RingBuffer<T>` history
- [x] System & per-core CPU telemetry (`SystemProcessorPerformanceInformation`) + topology/CPU info
- [x] RAM telemetry (In Use, Available, Commit, Cached, Paged/Non-Paged Pool)
- [x] Disk I/O (locale-independent `PdhAddEnglishCounterW`) + volume capacities
- [x] Network adapter throughput (`GetIfTable2` 64-bit counters + adapter addresses)
- [x] GPU adapters, Dedicated/Shared VRAM (DXGI `IDXGIAdapter3`) & 3D/Video/Copy engine utilization (PDH)

## Phase 3 — Deep Process Inspector (Process Hacker Capabilities)
- [ ] PEB reader (64-bit & WoW64 32-bit): command line, working directory, environment variables
- [ ] Security token inspection: owner/SID, integrity level, elevation, privileges, AppContainer
- [ ] Threads enumeration, per-thread CPU% tracking, Win32 start address resolution (`module+offset`), suspend/resume/terminate
- [ ] Loaded modules (DLLs) enumeration + `WinVerifyTrust` / catalog digital signature verification
- [ ] TCP/UDP socket table (IPv4 + IPv6) + per-PID & port lookup
- [ ] Open handles enumeration (`SystemExtendedHandleInformation`) with hang-proof bounded timeout on `NtQueryObject` + "Who locks this file?" (Restart Manager + handle scan)

## Phase 4 — IFEO Replacement, Escape Hatch & Helper Service
- [ ] IFEO status/enable/disable for `taskmgr.exe` + IFEO launch argument parser
- [ ] 3-level Escape Hatch to native `taskmgr.exe` (Shift startup bypass, RAII-guarded IFEO toggle + `ShellExecuteExW`, unprivileged `DEBUG_ONLY_THIS_PROCESS` fallback)
- [ ] Optional Windows Helper Service (`crates/service`) with Named Pipe IPC for UAC-free Level 2 Escape Hatch

## Phase 5 — Startup Items & Windows Services (Backend)
- [ ] Startup items enumeration (HKCU/HKLM Run/RunOnce, WOW6432Node, Startup folders) + `StartupApproved` enable/disable sync
- [ ] Windows Services enumeration (SCM) & Start / Stop / Restart / Start-Type control

## Phase 6 — UI Frontend (`crates/app`)
- [x] GPUI desktop application (`rustmgr.exe`) wired to Phases 0–2 (`Processes` & `Performance`)
- [x] Multi-theme system: Liquid Glass (Acrylic), Strict UI (Antigravity), and Windows Task Manager+ in both Dark and Light modes
- [ ] Wire Phases 3–5 views (Deep Process Inspector, IFEO / Escape Hatch settings, Startup & Services tabs) once backends are implemented
