use gpui::{Context, IntoElement, Window, div, prelude::*, px};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, h_flex, v_flex};
use sys_core::process::is_windows_explorer;

use crate::app::{RustMgrApp, ScrollTarget};
use crate::assets::AppIcon;
use crate::components::controls::{ButtonTone, CONTROL_HEIGHT, action_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::tr;
use crate::process_model::project_less_details_apps;
use crate::theme::TypeScale;

use super::menus::populate_process_menu;
use super::process_row::render_icon_slot;

/// Simplified Windows Task Manager "Less details" view showing only running windowed apps.
pub(super) fn render_less_details_view(
    app: &mut RustMgrApp,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = app.palette.clone();
    let lang = app.prefs.language;
    let s = tr(lang);
    let app_indices = project_less_details_apps(&app.snapshot.processes);
    let selected_key = app.selected_process;
    let selected_proc = app.selected_process_info().cloned();

    let entity_menu_base = cx.entity();
    let selected_prio = app.selected_priority;
    let rows: Vec<_> = app_indices
        .into_iter()
        .filter_map(|idx| {
            let proc = app.snapshot.processes.get(idx)?.clone();
            let icon_img = app.resolve_process_icon(&proc, window);
            let is_selected = selected_key == Some(proc.key());
            let key = proc.key();
            let pid = proc.pid;
            let title = proc.display_name().to_string();
            let subtitle = proc.name.clone();
            let proc_for_menu = proc.clone();
            let cur_prio = selected_prio
                .filter(|(p_id, _)| *p_id == pid)
                .map(|(_, pr)| pr);
            let ent_menu = entity_menu_base.clone();
            Some(
                h_flex()
                    .id(("less-app-row", idx))
                    .w_full()
                    .h(px(44.0))
                    .px_4()
                    .gap_3()
                    .items_center()
                    .rounded(p.radius_control)
                    .bg(if is_selected {
                        p.row_selected_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .border_1()
                    .border_color(if is_selected {
                        p.accent_border
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .hover(|st| {
                        if is_selected {
                            st
                        } else {
                            st.bg(p.row_hover_bg)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_process_row(Some(key), Some(pid), None, None, cx);
                    }))
                    .child(render_icon_slot(icon_img, &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(TypeScale::body_lg())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .child(ellipsis_text(title)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(TypeScale::body_sm())
                                    .text_color(p.text_muted)
                                    .child(ellipsis_text(subtitle)),
                            ),
                    )
                    .context_menu(move |menu, window, cx| {
                        populate_process_menu(
                            menu,
                            &proc_for_menu,
                            cur_prio,
                            lang,
                            ent_menu.clone(),
                            window,
                            cx,
                        )
                    }),
            )
        })
        .collect();

    let entity_action = cx.entity();

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::LessDetails, ev, window, cx);
                }))
                .child(
                    div()
                        .id("less-details-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .map(|mut el| {
                            el.style().restrict_scroll_to_axis = Some(true);
                            el
                        })
                        .track_scroll(&app.less_details_scroll_handle)
                        .child(
                            v_flex()
                                .w_full()
                                .pl_4()
                                .pr_4()
                                .py_3()
                                .gap_1()
                                .children(rows),
                        ),
                )
                .child(Scrollbar::vertical(&app.less_details_scroll_handle)),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(48.0))
                .px_4()
                .items_center()
                .justify_between()
                .bg(p.header_bg)
                .border_t_1()
                .border_color(p.border_subtle)
                .child(
                    action_btn(
                        "less-more-details-btn",
                        ButtonTone::Outline,
                        Some(Icon::new(AppIcon::Maximize2)),
                        Some(s.more_details),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_less_details(false, cx);
                    })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            action_btn(
                                "less-run-task-btn",
                                ButtonTone::Outline,
                                Some(Icon::new(AppIcon::Terminal)),
                                Some(s.run_new_task),
                                false,
                                CONTROL_HEIGHT,
                                None,
                                &p,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_run_task_dialog(window, cx);
                                },
                            )),
                        )
                        .when_some(selected_proc, |el, sel| {
                            let is_exp = is_windows_explorer(&sel.name);
                            let pid = sel.pid;
                            let name = sel.name.clone();
                            el.child(
                                action_btn(
                                    "less-end-or-restart",
                                    if is_exp {
                                        ButtonTone::Primary
                                    } else {
                                        ButtonTone::Danger
                                    },
                                    Some(Icon::new(if is_exp {
                                        AppIcon::RefreshCw
                                    } else {
                                        AppIcon::Power
                                    })),
                                    Some(if is_exp {
                                        s.restart_explorer
                                    } else {
                                        s.end_task
                                    }),
                                    false,
                                    CONTROL_HEIGHT,
                                    None,
                                    &p,
                                )
                                .on_click(move |_, window, cx| {
                                    entity_action.update(cx, |this, cx| {
                                        if is_exp {
                                            this.action_restart_explorer(pid, window, cx);
                                        } else {
                                            this.action_kill(pid, name.to_string(), window, cx);
                                        }
                                    });
                                }),
                            )
                        }),
                ),
        )
}
