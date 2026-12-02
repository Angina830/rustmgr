# rustmgr Roadmap

## Phase 0 — Core Foundation & Architecture
- [ ] Cargo workspace (`crates/sys-core` with zero GUI dependencies)
- [ ] Structured error handling and RAII Win32/NTAPI handle wrappers
- [ ] Lock-free immutable snapshot polling architecture (`ArcSwap<SystemSnapshot>`) with pause/resume and repaint callback hook
- [ ] Single-instance enforcement (Named Mutex + Named Pipe IPC forwarding)
- [ ] Safe Failover hooks (panic crash log + GPU-init failure fallback to native `taskmgr.exe`)

## Phase 1 — Process Engine (Backend)
- [ ] Single-syscall process enumeration via `NtQuerySystemInformation(SystemProcessInformation)`
- [ ] Per-process CPU%, Private/Working Set/Commit RAM, Disk I/O rates, Suspended & Efficiency Mode status
- [ ] Asynchronous metadata cache (executable path, file description/company/version, extracted RGBA icon)
- [ ] Flat, Grouped (Apps / Background / Windows), and creation-time-safe PPID Tree views
- [ ] High-speed fuzzy search (`nucleo-matcher`)
- [ ] Process actions: Kill, Kill Process Tree, Suspend/Resume, Priority, Affinity, Efficiency Mode (EcoQoS), Open File Location

## Phase 2 — Performance Telemetry & History (Backend)
- [ ] 60-second generic `RingBuffer<T>` history
- [ ] System & per-core CPU telemetry (`SystemProcessorPerformanceInformation`) + topology/CPU info
- [ ] RAM telemetry (In Use, Available, Commit, Cached, Paged/Non-Paged Pool)
- [ ] Disk I/O (locale-independent `PdhAddEnglishCounterW`) + volume capacities
- [ ] Network adapter throughput (`GetIfTable2` 64-bit counters + adapter addresses)
- [ ] GPU adapters, Dedicated/Shared VRAM (DXGI `IDXGIAdapter3`) & 3D/Video/Copy engine utilization (PDH)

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
- [ ] Decide UI engine, visual design, layout, and feature surface with the user before implementation begins
