use gpui::{IntoElement, Window, div, prelude::*, px};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{WindowExt as _, h_flex, v_flex};

use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{Language, Strings, tr};
use crate::theme::{ThemePalette, TypeScale};

/// Complete list of localized shortcut descriptions + keycap strings shared between Settings
/// and the `F1` / `?` Quick Shortcuts modal.
#[must_use]
pub(crate) fn shortcut_entries(s: &Strings) -> Vec<(&'static str, &'static str)> {
    vec![
        (s.sc_search, "Ctrl + F"),
        (s.sc_nav_arrows, "↑ / ↓ / PgUp / PgDn"),
        (s.sc_nav_tree_expand, "← / →"),
        (s.sc_nav_enter, "Enter"),
        (s.sc_hold_ctrl, s.sc_key_hold_ctrl),
        (s.sc_copy_row, "Ctrl + C"),
        (s.sc_kill, "Delete"),
        (s.sc_kill_tree, "Shift + Delete"),
        (s.sc_export, "Ctrl + E"),
        (s.sc_run_task, "Ctrl + N"),
        (s.sc_file_lock, "Ctrl + Shift + L"),
        (s.sc_uac_elevate, "Ctrl + Shift + U"),
        (s.sc_native_taskmgr, "Ctrl + Shift + M"),
        (s.sc_always_on_top, "Ctrl + T"),
        (s.sc_switch_tabs, "Ctrl + 1..7"),
        (s.sc_open_settings, "Ctrl + ,"),
        (s.sc_toggle_sidebar, "Ctrl + B"),
        (s.sc_toggle_split_view, "Ctrl + \\"),
        (s.sc_pause, "Ctrl + P"),
        (s.sc_refresh, "F5"),
        (s.sc_cycle_theme, "Ctrl + Shift + T"),
        (s.sc_toggle_mode, "Ctrl + Shift + D"),
        (s.sc_shortcuts_help, "F1 / ?"),
    ]
}

/// Opens a centered keyboard shortcuts cheatsheet dialog (captured by value; zero `RustMgrApp` read).
pub(crate) fn show_shortcuts_dialog(
    palette: ThemePalette,
    lang: Language,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let s = tr(lang);
    let title = s.shortcuts_dialog_title;
    let subtitle = s.settings_group_shortcuts_desc;
    let cancel_lbl = s.dlg_cancel;
    let entries = shortcut_entries(s);

    window.open_dialog(cx, move |dialog, _, _| {
        let p = &palette;
        dialog
            .title(title)
            .width(px(620.0))
            .button_props(DialogButtonProps::default().cancel_text(cancel_lbl))
            .footer(|_, cancel, window, cx| vec![cancel(window, cx)])
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_size(TypeScale::body())
                            .text_color(p.text_muted)
                            .child(subtitle),
                    )
                    .child(
                        div()
                            .id("shortcuts-dialog-list")
                            .max_h(px(400.0))
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .pr_3()
                                    .grid()
                                    .grid_cols(2)
                                    .gap_x_4()
                                    .gap_y_1()
                                    .children(
                                        entries
                                            .iter()
                                            .map(|&(label, keys)| shortcut_row(label, keys, p)),
                                    ),
                            ),
                    ),
            )
    });
}

pub(super) fn shortcut_row(
    action: &'static str,
    keys: &'static str,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_2()
        .py_1()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(TypeScale::body())
                .text_color(p.text_secondary)
                .child(ellipsis_text(action)),
        )
        .child(
            div()
                .flex_shrink_0()
                .px_2()
                .h(px(20.0))
                .flex()
                .items_center()
                .rounded(p.radius_badge)
                .bg(p.elevated_bg)
                .border_1()
                .border_color(p.border_subtle)
                .font_family(p.font_mono)
                .text_size(TypeScale::body_sm())
                .text_color(p.text_secondary)
                .child(keys),
        )
}
