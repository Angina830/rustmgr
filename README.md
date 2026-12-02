# rustmgr

A fast, zero-freeze Rust replacement for the Windows 11 Task Manager, combining everyday task management with Process Hacker–grade deep inspection and a safe Escape Hatch back to native `taskmgr.exe`.

## Goals

- **Zero UI-thread blocking**: All NTAPI, Win32, DXGI, PDH, and shell metadata collection runs on dedicated background threads, publishing immutable `Arc<SystemSnapshot>` state via lock-free atomic swaps.
- **Native speed**: Direct `NtQuerySystemInformation` process/thread/CPU snapshots instead of slow WMI or per-process polling loops.
- **Deep Process Inspection**: On-demand PEB inspection (command line, working directory, environment variables), security token & integrity level, threads, loaded DLLs & digital signatures, TCP/UDP sockets, and open file handles ("who locks this file?").
- **Safe System Replacement (IFEO + 3-Level Escape Hatch)**:
  - Integrates as the system Task Manager via `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe`.
  - **Level 1**: Hold `Shift` during launch to bypass directly into native `taskmgr.exe` before any GUI initialization.
  - **Level 2**: Temporary IFEO toggle + `ShellExecuteExW` (with RAII restore guard, optionally delegated to the helper service) to launch native `taskmgr.exe` with `autoElevate` and `uiAccess` intact.
  - **Level 3**: Unprivileged fallback via `CreateProcessW(..., DEBUG_ONLY_THIS_PROCESS)` + `DebugActiveProcessStop`.
  - **Automatic Failover**: Panic hook and GPU-init failover hook automatically fall back to native `taskmgr.exe` so you are never locked out of a Task Manager.

## Workspace Layout

```text
rustmgr/
├── Cargo.toml            # Cargo workspace manifest
├── rust-toolchain.toml   # Pinned stable-x86_64-pc-windows-msvc toolchain
├── ROADMAP.md            # Development phases and progress
└── crates/
    ├── sys-core/         # Zero-GUI Windows telemetry, process control, deep inspector, IFEO & escape hatch
    ├── service/          # (Phase 4) Optional Windows helper service for seamless unprivileged IFEO toggle
    └── app/              # GPUI desktop frontend (Liquid Glass, Strict UI, Task Manager+ in Dark & Light modes)
```

## Building & Running

Requires Rust (1.95+) on Windows (`x86_64-pc-windows-msvc`, automatically selected via `rust-toolchain.toml`).

```powershell
cargo run --release
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License

MIT — see [LICENSE-MIT](LICENSE-MIT).
