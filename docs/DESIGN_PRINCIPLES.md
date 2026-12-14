# rustmgr design principles

Short rules that keep the UI consistent as features are added. Read this before changing anything visible, and update it when a rule changes.

## 1. Product scope

rustmgr is a fast, light Task Manager replacement. It is not an all-in-one toolkit.

Before adding a feature, ask: does it help the user quickly see what is loading the system, or quickly do something about it? If not, do not add it.

Out of scope: chat bots, Docker management, "cleaners" and "RAM optimizers", Windows tweak collections, hardware fan control.

## 2. UI rules

1. **One home screen.** `Processes` is the main screen. Everything else is secondary (tab, side panel, dialog).
2. **Brand once.** The app name and icon appear once (window title bar). Do not repeat them in the sidebar or the header.
3. **One place per action.** Do not duplicate the same button in several panels.
4. **Shared tokens only.** Colors, radii, row height, fonts (`ThemePalette`), typography (`TypeScale`), and spacing (`Space`) come from `crates/app/src/theme/`. Do not hard-code them in a view.
5. **Columns stay readable.** A column cannot be narrowed so far that its header is cut off. Empty columns should not waste width.
6. **Match neighbors.** A new screen reuses the spacing rhythm and type sizes of existing screens.
7. **Two themes only:** Strict UI (Antigravity) and Task Manager+, each in Dark and Light. Do not bring back Liquid Glass.

## 3. Type scale (`crates/app/src/theme/tokens.rs` — `TypeScale`)

All UI views and components use only these 6 integer pixel sizes (no half pixels):

| Token | Size | Use |
|---|---|---|
| `TypeScale::CAPTION` | 10 px | footers, secondary labels, badges |
| `TypeScale::BODY_SM` | 11 px | table headers/cells, chips, secondary descriptions |
| `TypeScale::BODY` | 12 px | default text, buttons, numeric cells |
| `TypeScale::BODY_LG` | 13 px | emphasized rows, panel headers, titlebar titles |
| `TypeScale::TITLE` | 15 px | section and card titles, overview stat tiles |
| `TypeScale::DISPLAY` | 20 px | big numbers and page headers on Performance & Settings |

## 3b. Spacing scale (`crates/app/src/theme/tokens.rs` — `Space`)

Padding, gaps and margins use only these steps (`gap_1..4`, `px_1..4`, `py_1..4`, `p_1..4`, `pl_6`/`pr_6`). No half steps (`0.5`, `1.5`, `2.5`) and no one-off pixel values:

| Token | Size | Typical use |
|---|---|---|
| `Space::S1` | 4 px | gap inside a chip or between icon and label |
| `Space::S2` | 8 px | gap between controls, default row padding |
| `Space::S3` | 12 px | padding inside cards and panels |
| `Space::S4` | 16 px | gap between sections, window content padding, scrollbar clearance |
| `Space::S6` | 24 px | large separation between page blocks |

## 4. Technical invariants (GPUI 0.2.x)

- Never use `.truncate()`, `.text_ellipsis()` or `.line_clamp(1)`: DirectWrite panics on Cyrillic. Use `components::ellipsis::ellipsis_text`.
- Call `window.request_animation_frame()` only inside `render()`, never in event handlers.
- Keep `gpui_component::TitleBar` outside `.track_focus(...)` and keep `.overflow_hidden()` on the root shell.
- Do not call `GetWindowTextW` on other processes' windows. Do not call `NtQueryObject(ObjectNameInformation)` without a timeout and `CancelSynchronousIo`.
- Check `window.has_active_dialog(cx)` before opening a dialog. Do not read `app_entity` inside dialog builders.
- Ignore IME overlay windows (`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) when searching for the main window.

## 5. Release checklist

- [ ] Every tab, both themes, two window sizes, display scale 100% and 150%.
- [ ] Before/after screenshots for any visible change.
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] Idle GPU stays low (see benchmarks); smooth scrolling still works.

## 6. Known drift & resolved items

- **Resolved in `v1.2.0`**:
  - Unified `TypeScale` (6 integer steps) and `Space` (5 integer steps) in `crates/app/src/theme/tokens.rs` across all views and components.
  - Proportional `ProcessColumnWidths::resolve_for_width` with EN/RU header-safe minimums so columns fill available viewport width and never clip headers.
  - Optional Split View (`Processes` left + compact `Performance` right, `Ctrl+\`) for viewports `>= 1100 px`.
