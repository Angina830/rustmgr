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
4. **Shared tokens only.** Colors, radii, row height and fonts come from `ThemePalette` in `crates/app/src/theme.rs`. Do not hard-code them in a view.
5. **Columns stay readable.** A column cannot be narrowed so far that its header is cut off. Empty columns should not waste width.
6. **Match neighbors.** A new screen reuses the spacing rhythm and type sizes of existing screens.
7. **Two themes only:** Strict UI (Antigravity) and Task Manager+, each in Dark and Light. Do not bring back Liquid Glass.

## 3. Type scale (proposed, not yet applied)

Current code uses 14 different inline `text_size(px(...))` values, many of them half pixels (9.5, 10.5, 11.5, 12.5, 13.5, 14.5). This is the main source of visual drift between tabs.

Proposed scale (use only these):

| Token | Size | Use |
|---|---|---|
| `caption` | 10 px | footers, secondary labels |
| `body_sm` | 11 px | table cells, chips |
| `body` | 12 px | default text, buttons |
| `body_lg` | 13 px | emphasized rows, inputs |
| `title` | 15 px | section and panel titles |
| `display` | 20 px | big numbers on Performance |

Migration is a separate, reviewed change. Do not mix it with feature work.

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

## 6. Known drift (to fix, tracked here)

- 14 distinct inline font sizes instead of a scale (section 3).
- Column widths are fixed pixels (`ProcessColumnWidths`), so proportions drift with window size and display scale.
- No shared spacing constants: paddings and gaps are inline per view.
