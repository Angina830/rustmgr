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

## 3. Type scale (approved, not yet applied in code)

Current code uses 14 different inline `text_size(px(...))` values, many of them half pixels (9.5, 10.5, 11.5, 12.5, 13.5, 14.5). This is the main source of visual drift between tabs.

Approved scale (use only these; no half pixels):

| Token | Size | Use |
|---|---|---|
| `caption` | 10 px | footers, secondary labels |
| `body_sm` | 11 px | table cells, chips |
| `body` | 12 px | default text, buttons |
| `body_lg` | 13 px | emphasized rows, inputs |
| `title` | 15 px | section and panel titles |
| `display` | 20 px | big numbers on Performance |

Migration is a separate, reviewed change. Do not mix it with feature work.

## 3b. Spacing scale (approved, not yet applied in code)

Padding, gaps and margins use only these steps. No half steps (`0.5`, `1.5`, `2.5`) and no one-off pixel values.

| Token | Size | Typical use |
|---|---|---|
| `space_1` | 4 px | gap inside a chip or between icon and label |
| `space_2` | 8 px | gap between controls, default row padding |
| `space_3` | 12 px | padding inside cards and panels |
| `space_4` | 16 px | gap between sections, window content padding |
| `space_6` | 24 px | large separation between page blocks |

In GPUI, `gap_1/2/3/4` map to 4/8/12/16 px, so prefer the named helpers over `px(...)`. The most used values today are `gap_2` (50 uses), `gap_1` (33) and `gap_3` (28); they already fit this scale. Values to migrate: right paddings of 20, 22, 28 and 34 px in table cells, and `py` of 0.5 and 2.5.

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
- No shared spacing constants: paddings and gaps are inline per view (see section 3b for the approved scale).
