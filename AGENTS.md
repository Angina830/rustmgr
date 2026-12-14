# Agent Instructions for `rustmgr`

## 1. Navigation & Architecture Sync (Mandatory)
- **Before reading or editing code:** Read `ARCHITECTURE.md` first to locate the exact crate and submodule (`sys-core`, `service`, `app/src/app/*`, `app/src/views/*`). Do NOT browse unrelated files or read whole directories blindly.
- **After modifying modules or structure:** Whenever you add, rename, split, merge, delete, or significantly repurpose any source file, module, or top-level responsibility, **update `ARCHITECTURE.md` before finishing your task** so it stays accurate and around ~150 lines.
- **Modularity:** Keep source files small and focused (`< ~900` lines). Place new features into appropriate submodules rather than growing monolithic files.

## 2. Hard Technical Invariants
- **Never edit `vendor/gpui/`** unless the user explicitly asks to change GPUI itself.
- **Zero UI-thread blocking:** Never run Win32 / NTAPI / PDH / DXGI / `WinVerifyTrust` / Restart Manager / `VirtualQueryEx` / `MiniDumpWriteDump` / Registry / SCM / Pipe IPC on the GPUI thread; use `cx.background_executor()` or `TelemetryPoller`.
- **UTF-8 / Cyrillic truncation safety (GPUI 0.2.2):** NEVER use `.truncate()`, `.text_ellipsis()`, or `.line_clamp(1)` on GPUI text elements (panics inside DirectWrite on Cyrillic). Always use `crate::components::ellipsis::{ellipsis_text, ellipsis_text_with_suffix}`.
- **Safe animation scheduling:** Call `window.request_animation_frame()` only inside `Render::render()`, never inside event handlers.
- **Titlebar & focus invariants:** Keep `gpui_component::TitleBar` outside `.track_focus(...)` and keep `.overflow_hidden()` on the root shell. Interactive elements inside `TitleBar` must wrap clicks with `titlebar_interactive(...)` (`.occlude()` + `MouseButton::Left` drag guard) so `WindowControlArea::Drag` stays limited to empty titlebar space.
- **Dialog safety & hang-proof NTAPI:** Never call `app_entity.read(cx)` inside `Dialog` builders; check `window.has_active_dialog(cx)` first. Never call `GetWindowTextW` on foreign windows or un-isolated `NtQueryObject(ObjectNameInformation)`.

## 3. UI & Roadmap Consistency
- Before any visual/UI change, read `docs/DESIGN_PRINCIPLES.md` and preserve full support for **Strict UI** & **Task Manager+** (Dark & Light) and **EN / RU** localization (`crates/app/src/i18n/`).
- Check `ROADMAP.md` / `docs/ROADMAP.md` before adding product-level scope (`v1.2.0` UI/Split View, `v1.3.0` ~35 MB RAM optimization).

## 4. Verification Commands (Windows PowerShell 5.1 — use `;`, not `&&`)
- Before reporting code changes complete, run from the repo root:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
- Do not kill a running `rustmgr.exe` or commit/push to Git unless explicitly requested.
