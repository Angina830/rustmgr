use gpui::{App, Entity, IntoElement, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use sys_core::inspector::FileLockerInfo;
use sys_core::process::is_windows_explorer;

use crate::app::{FileLockFinderState, RustMgrApp};
use crate::components::controls::{ButtonTone, ICON_BTN_COMPACT, action_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{Language, file_lock_source_label, tr};
use crate::theme::{ThemePalette, TypeScale};

use super::common::*;

/// Opens the native `"Who locks this file?"` dialog backed by Windows Restart Manager
/// and hang-proof NT handle scanning.
///
/// Never calls `app_entity.read(cx)` inside the dialog builder closure to remain 100% safe
/// against GPUI re-entrant borrows during `Root::render_dialog_layer`.
pub fn show_file_lock_dialog(
    app_entity: Entity<RustMgrApp>,
    path_input: Entity<InputState>,
    state_entity: Entity<FileLockFinderState>,
    palette: ThemePalette,
    lang: Language,
    window: &mut Window,
    cx: &mut App,
) {
    let s = tr(lang);
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = state_entity.read(cx).clone();
        let p = &palette;
        let in_find = path_input.clone();
        let st_find = state_entity.clone();
        let app_find = app_entity.clone();
        let app_row_base = app_entity.clone();
        let st_row_base = state_entity.clone();
        let in_row_base = path_input.clone();

        let results_area: Option<gpui::AnyElement> = if state.scanning {
            Some(
                v_flex()
                    .w_full()
                    .p_3()
                    .rounded(p.radius_control)
                    .bg(p.surface_bg)
                    .border_1()
                    .border_color(p.border_subtle)
                    .child(
                        div()
                            .text_size(TypeScale::body())
                            .text_color(p.accent)
                            .child(s.dlg_file_lock_scanning),
                    )
                    .into_any_element(),
            )
        } else if let Some(err) = &state.error {
            Some(
                v_flex()
                    .w_full()
                    .p_3()
                    .rounded(p.radius_control)
                    .bg(p.danger.alpha(0.12))
                    .border_1()
                    .border_color(p.danger.alpha(0.35))
                    .child(
                        div()
                            .text_size(TypeScale::body())
                            .text_color(p.danger)
                            .child(err.clone()),
                    )
                    .into_any_element(),
            )
        } else if let Some(results) = &state.results {
            if results.is_empty() {
                Some(
                    v_flex()
                        .w_full()
                        .p_3()
                        .rounded(p.radius_control)
                        .bg(p.surface_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            div()
                                .text_size(TypeScale::body())
                                .text_color(p.text_muted)
                                .child(s.dlg_file_lock_empty),
                        )
                        .into_any_element(),
                )
            } else {
                Some(
                    v_flex()
                        .id("file-lock-results-scroll")
                        .w_full()
                        .max_h(px(280.0))
                        .overflow_y_scrollbar()
                        .child(v_flex().w_full().min_w_0().pr_3().gap_2().children(
                            results.iter().enumerate().map(|(idx, locker)| {
                                render_file_lock_result_row(
                                    idx,
                                    locker,
                                    lang,
                                    p,
                                    app_row_base.clone(),
                                    st_row_base.clone(),
                                    in_row_base.clone(),
                                )
                            }),
                        ))
                        .into_any_element(),
                )
            }
        } else {
            None
        };

        let is_scanning = state.scanning;
        let find_label = s.dlg_file_lock_find;
        let st_close = state_entity.clone();

        dialog
            .title(s.dlg_file_lock_title)
            .width(px(560.0))
            .button_props(DialogButtonProps::default().cancel_text(s.dlg_file_lock_close))
            // Pressing Enter triggers scan via `InputEvent::PressEnter`; return `false` from
            // `on_ok` so `gpui-component`'s default `Confirm` handler never auto-closes the
            // dialog before the user sees the scan results.
            .on_ok(|_, _, _| false)
            .on_close(move |_, _, cx| {
                st_close.update(cx, |st, _| {
                    st.closed = true;
                });
            })
            .footer(move |_, cancel, window, cx| {
                let in_find = in_find.clone();
                let st_find = st_find.clone();
                let app_find = app_find.clone();
                vec![
                    cancel(window, cx),
                    Button::new("file-lock-find-btn")
                        .primary()
                        .disabled(is_scanning)
                        .icon(Icon::new(IconName::Search))
                        .label(find_label)
                        .on_click(move |_, window, cx| {
                            let query_path = in_find.read(cx).value().to_string();
                            app_find.update(cx, |this, cx| {
                                this.run_file_lock_scan(query_path, st_find.clone(), window, cx);
                            });
                        })
                        .into_any_element(),
                ]
            })
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_size(TypeScale::body())
                            .text_color(p.text_secondary)
                            .child(s.dlg_file_lock_desc),
                    )
                    // IMPORTANT: Keep `v_flex().gap_3()` WITHOUT `.w_full()` (matching
                    // `show_run_task_dialog`) — placing `.w_full()` on a `Dialog`'s scrollable
                    // child causes `gpui-component` 0.5.1's `Input` `TextElement` horizontal
                    // scroll math to compute a 0px width when the clear button appears.
                    .child(Input::new(&path_input).small().cleanable(true))
                    .when_some(results_area, |el, area| el.child(area)),
            )
    });
}

pub(super) fn render_file_lock_result_row(
    idx: usize,
    locker: &FileLockerInfo,
    lang: Language,
    p: &ThemePalette,
    app_entity: Entity<RustMgrApp>,
    state_entity: Entity<FileLockFinderState>,
    path_input: Entity<InputState>,
) -> impl IntoElement {
    let s = tr(lang);
    let pid = locker.pid;
    let proc_name = locker.process_name.clone();
    let is_exp = is_windows_explorer(&proc_name);
    let subtitle = locker
        .app_name
        .as_deref()
        .filter(|a| !a.eq_ignore_ascii_case(&locker.process_name))
        .map(|a| format!("PID {pid} · {a}"))
        .unwrap_or_else(|| format!("PID {pid}"));
    let first_handle_path = locker
        .matched_handles
        .first()
        .map(|(hv, hp)| format!("0x{hv:X} · {hp}"));
    let extra_handles = locker.matched_handles.len().saturating_sub(1);
    let app_inspect = app_entity.clone();
    let app_kill = app_entity;
    let name_kill = proc_name.clone();
    let st_inspect = state_entity.clone();
    let can_kill_locker = pid > 4 && pid != std::process::id();

    v_flex()
        .w_full()
        .min_w_0()
        .px_3()
        .py_2()
        .gap_1()
        .rounded(p.radius_control)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(TypeScale::body_lg())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(ellipsis_text(proc_name)),
                                )
                                .child(badge_pill(
                                    file_lock_source_label(locker.source, lang),
                                    p.accent,
                                    p.accent_soft,
                                    p,
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .font_family(p.font_mono)
                                .text_size(TypeScale::body_sm())
                                .text_color(p.text_muted)
                                .child(ellipsis_text(subtitle)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .child(
                            action_btn(
                                ("fl-inspect", idx),
                                ButtonTone::Outline,
                                None,
                                Some(s.dlg_file_lock_inspect),
                                false,
                                ICON_BTN_COMPACT,
                                None,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                st_inspect.update(cx, |st, _| {
                                    st.closed = true;
                                });
                                window.close_dialog(cx);
                                app_inspect.update(cx, |this, cx| {
                                    this.inspect_pid_handles(pid, window, cx);
                                });
                            }),
                        )
                        .child(
                            action_btn(
                                ("fl-kill", idx),
                                if is_exp {
                                    ButtonTone::Primary
                                } else {
                                    ButtonTone::Danger
                                },
                                None,
                                Some(if is_exp {
                                    s.restart_explorer
                                } else {
                                    s.end_task
                                }),
                                !can_kill_locker,
                                ICON_BTN_COMPACT,
                                None,
                                p,
                            )
                            .when(can_kill_locker, |el| {
                                el.on_click(move |_, window, cx| {
                                    let path_again = path_input.read(cx).value().to_string();
                                    let st_clone = state_entity.clone();
                                    app_kill.update(cx, |this, cx| {
                                        this.kill_file_locker_and_rescan(
                                            pid,
                                            name_kill.clone(),
                                            path_again,
                                            st_clone,
                                            window,
                                            cx,
                                        );
                                    });
                                })
                            }),
                        ),
                ),
        )
        .when_some(first_handle_path, |el, hp| {
            let line = if extra_handles > 0 {
                format!("{hp} (+{extra_handles})")
            } else {
                hp
            };
            el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(p.font_mono)
                    .text_size(TypeScale::caption())
                    .text_color(p.text_secondary)
                    .child(ellipsis_text(line)),
            )
        })
}
