# rustmgr

A fast, GPU-rendered Task Manager alternative for Windows, written in Rust with [GPUI](https://www.gpui.rs/).
Process data comes straight from `NtQuerySystemInformation`, is collected on background threads, and reaches the UI as immutable snapshots, so the interface never blocks on system calls.

> **Status: early alpha (v0.1.0).** The Task Manager part works. The IFEO "replace system Task Manager" mode and the Process Hacker-style deep inspector are planned but **not implemented yet** (see [ROADMAP.md](ROADMAP.md)).

## What works today

- **Processes**: Grouped (Apps / Background / Windows), flat and PPID-tree views; resizable columns; sorting; fuzzy search (name, PID, description); "keep selected process in place"; per-process CPU / memory / disk / GPU.
- **Process actions**: End task, end process tree, suspend / resume, priority, CPU affinity, Efficiency Mode (EcoQoS), open file location (respects a custom default file manager), safe restart for `explorer.exe`.
- **Performance**: live 60-second charts for CPU (overall and per core), memory, every physical disk, every network adapter and GPU (3D / copy / video engines, dedicated and shared VRAM).
- **App history, Startup apps, Users, Details, Services** tabs, with start / stop / restart for services and enable / disable for startup entries.
- **Escape hatch**: `Ctrl+Shift+M` (or the titlebar button) opens the native Windows Task Manager. Starting with `Shift` held, or with `--native-taskmgr`, launches `taskmgr.exe` directly. A panic or GPU-init failure writes a crash log to `%LOCALAPPDATA%\rustmgr\`.
- **Run new task**, **always on top**, compact "Fewer details" mode, single instance.
- **Themes**: Strict UI and Task Manager+, each in Dark and Light. **Languages**: English and Russian.

## Build and run

Requires Rust 1.95+ on Windows (`x86_64-pc-windows-msvc`, selected by `rust-toolchain.toml`) and the MSVC build tools.

```powershell
cargo run --release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Use the **release** build. Debug builds of GPUI apps are very slow and will stutter.

## Workspace layout

```text
crates/
  sys-core/   Windows telemetry and process control (no GUI dependencies)
  app/        GPUI desktop frontend (rustmgr.exe)
```

## Notes

- Some actions on protected or other-user processes need administrator rights; rustmgr reports access errors instead of failing silently.
- Tools that enumerate and control other processes can trigger antivirus heuristics. The source is here to read and build yourself.
- Unaffiliated with Process Hacker / System Informer or Microsoft.

## License

MIT, see [LICENSE-MIT](LICENSE-MIT).
