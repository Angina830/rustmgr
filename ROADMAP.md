# Roadmap

## Done

- [x] Lock-free snapshot polling (`ArcSwap`), pause / resume, single instance (mutex + named pipe)
- [x] Process engine: `NtQuerySystemInformation`, CPU / memory / disk / GPU per process, metadata and icon cache
- [x] Flat, grouped and PPID-tree views, fuzzy search
- [x] Process actions: kill, kill tree, suspend / resume, priority, affinity, EcoQoS, open file location, explorer restart
- [x] System telemetry: CPU (per core), memory, disks (PDH), network (`GetIfTable2`), GPU (DXGI + PDH), 60 s history
- [x] Startup apps and Windows services (enumerate, enable / disable, start / stop / restart)
- [x] GPUI frontend: Processes, Performance, App history, Startup, Users, Details, Services, Settings
- [x] Themes (Strict UI, Task Manager+; Dark / Light), English and Russian
- [x] Native Task Manager launch (`Ctrl+Shift+M`, `Shift` at startup, `--native-taskmgr`), crash log on panic / GPU init failure

## Planned

- [ ] Deep process inspector: PEB (command line, environment), token and integrity level, threads, loaded modules with signature check, TCP / UDP sockets, open handles and "who locks this file?"
- [ ] IFEO mode: optional replacement of `taskmgr.exe` (`Ctrl+Shift+Esc`) with a clearly reversible toggle
- [ ] Escape hatch that preserves the native `autoElevate` / `uiAccess` behaviour while IFEO is active
- [ ] Optional helper service for UAC-free elevated actions
- [ ] Memory map view and process dumps
- [ ] High-DPI and multi-GPU verification
- [ ] Installer, winget / scoop manifests
