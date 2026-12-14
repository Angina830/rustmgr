use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, h_flex, v_flex};
use sys_core::process::{ProcessInfo, SortDirection, is_windows_explorer};

use crate::app::{DetailsSort, ExportScope, RustMgrApp, ScrollTarget};
use crate::assets::AppIcon;
use crate::components::controls::{ButtonTone, CONTROL_HEIGHT, action_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_count, format_memory_compact, format_percent};
use crate::i18n::{status_label_i18n, tr};
use crate::theme::TypeScale;
use crate::views::processes::populate_process_menu;

use super::common::*;
use super::*;

/// Returns sorted, search-filtered process indices matching the `Details` table order.
#[must_use]
pub(crate) fn sorted_filtered_details_indices(
    processes: &[ProcessInfo],
    query: &str,
    sort: (DetailsSort, SortDirection),
) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    let (sort_col, sort_dir) = sort;
    let mut indices: Vec<usize> = processes
        .iter()
        .enumerate()
        .filter(|(_, pr)| {
            if q.is_empty() {
                return true;
            }
            pr.name.to_ascii_lowercase().contains(&q)
                || pr.pid.to_string().contains(&q)
                || pr
                    .username
                    .as_deref()
                    .is_some_and(|u| u.to_ascii_lowercase().contains(&q))
                || pr
                    .metadata
                    .as_deref()
                    .and_then(|m| m.file_description.as_deref())
                    .is_some_and(|d| d.to_ascii_lowercase().contains(&q))
        })
        .map(|(i, _)| i)
        .collect();

    indices.sort_by(|&ai, &bi| {
        let a = &processes[ai];
        let b = &processes[bi];
        let ord = match sort_col {
            DetailsSort::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            DetailsSort::Pid => a.pid.cmp(&b.pid),
            DetailsSort::Status => (a.status as u8).cmp(&(b.status as u8)),
            DetailsSort::User => a
                .username
                .as_deref()
                .unwrap_or("")
                .cmp(b.username.as_deref().unwrap_or("")),
            DetailsSort::Cpu => a.cpu_percent.total_cmp(&b.cpu_percent),
            DetailsSort::PrivateMem => a.memory_private_bytes.cmp(&b.memory_private_bytes),
            DetailsSort::WorkingSet => a.memory_working_set_bytes.cmp(&b.memory_working_set_bytes),
            DetailsSort::Threads => a.thread_count.cmp(&b.thread_count),
            DetailsSort::Handles => a.handle_count.cmp(&b.handle_count),
            DetailsSort::Priority => a.base_priority.cmp(&b.base_priority),
        };
        let directed = match sort_dir {
            SortDirection::Ascending => ord,
            SortDirection::Descending => ord.reverse(),
        };
        directed.then_with(|| a.pid.cmp(&b.pid))
    });
    indices
}

/// Renders the Details tab (`Подробности`) with full flat process listing including PID 0 & PID 4.
pub fn render_details_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let (sort_col, sort_dir) = app.details_sort;
    let indices = sorted_filtered_details_indices(
        &app.snapshot.processes,
        app.extra_search_query.as_ref(),
        app.details_sort,
    );

    let total_count = indices.len();
    let selected = app.selected_process_info().cloned();
    let actions = h_flex()
        .items_center()
        .gap_1()
        .child(export_table_button(
            "details-export-btn",
            ExportScope::Details,
            app.prefs.language,
            &p,
            cx.entity(),
        ))
        .child(
            action_btn(
                "details-run-task",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::Terminal)),
                Some(s.run_new_task),
                false,
                CONTROL_HEIGHT,
                None,
                &p,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_run_task_dialog(window, cx);
            })),
        )
        .when_some(selected, |el, sel| {
            let pid = sel.pid;
            let nm = sel.name.clone();
            if is_windows_explorer(&nm) {
                el.child(
                    action_btn(
                        "details-restart-explorer",
                        ButtonTone::Warning,
                        Some(Icon::new(AppIcon::RefreshCw)),
                        Some(s.restart_explorer),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_restart_explorer(pid, window, cx);
                    })),
                )
            } else {
                el.child(
                    action_btn(
                        "details-end-task",
                        ButtonTone::Danger,
                        Some(Icon::new(AppIcon::Power)),
                        Some(s.end_task),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_kill(pid, nm.to_string(), window, cx);
                    })),
                )
            }
        })
        .into_any_element();

    let sort_hdr = |id: &'static str,
                    label: &'static str,
                    col: DetailsSort,
                    width: Option<f32>,
                    right: bool| {
        let active = sort_col == col;
        let arrow = if active {
            match sort_dir {
                SortDirection::Ascending => " ▲",
                SortDirection::Descending => " ▼",
            }
        } else {
            ""
        };
        h_flex()
            .id(id)
            .map(|el| match width {
                Some(w) => el.w(px(w)).flex_shrink_0(),
                None => el.flex_1().min_w(px(90.0)),
            })
            .h_full()
            .px_2()
            .items_center()
            .overflow_hidden()
            .map(|el| if right { el.justify_end() } else { el })
            .cursor_pointer()
            .text_size(TypeScale::body_sm())
            .font_weight(if active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if active { p.accent } else { p.text_muted })
            .hover(|st| st.text_color(p.text_primary))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_details_sort(col, cx);
            }))
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .child(ellipsis_text(format!("{label}{arrow}"))),
            )
    };

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_details,
            s.details_subtitle,
            total_count,
            app,
            &p,
            actions,
        ))
        .child(
            h_flex()
                .w_full()
                .h(px(30.0))
                .flex_shrink_0()
                .pr(px(SCROLLBAR_GUTTER))
                .bg(p.header_bg)
                .border_b_1()
                .border_color(p.border_subtle)
                .child(sort_hdr(
                    "det-name",
                    s.col_name,
                    DetailsSort::Name,
                    Some(164.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-pid",
                    s.col_pid,
                    DetailsSort::Pid,
                    Some(60.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-status",
                    s.col_status,
                    DetailsSort::Status,
                    Some(96.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-user",
                    s.col_user,
                    DetailsSort::User,
                    Some(108.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-cpu",
                    s.col_cpu,
                    DetailsSort::Cpu,
                    Some(64.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-mem",
                    s.col_memory,
                    DetailsSort::PrivateMem,
                    Some(86.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-ws",
                    s.col_working_set,
                    DetailsSort::WorkingSet,
                    Some(124.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-thr",
                    s.col_threads,
                    DetailsSort::Threads,
                    Some(76.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-hdl",
                    s.col_handles,
                    DetailsSort::Handles,
                    Some(108.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-prio",
                    s.col_priority,
                    DetailsSort::Priority,
                    Some(96.0),
                    true,
                ))
                .child(plain_hdr(s.col_description, None, false, &p)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Details, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "details-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, window, cx| {
                            let pal = this.palette.clone();
                            let lang = this.prefs.language;
                            let entity = cx.entity();
                            range
                                .map(|idx| {
                                    let Some(proc): Option<ProcessInfo> =
                                        this.snapshot.processes.get(indices[idx]).cloned()
                                    else {
                                        return div().h(px(ROW_HEIGHT)).into_any_element();
                                    };
                                    let pkey = proc.key();
                                    let pid = proc.pid;
                                    let is_sel = this.selected_process == Some(pkey);
                                    let icon_img = this.resolve_process_icon(&proc, window);
                                    let desc = proc
                                        .metadata
                                        .as_deref()
                                        .and_then(|m| m.file_description.as_deref())
                                        .unwrap_or("")
                                        .to_string();
                                    let user = proc.username.as_deref().unwrap_or("—").to_string();
                                    let cur_prio = this
                                        .selected_priority
                                        .filter(|(p, _)| *p == pid)
                                        .map(|(_, pr)| pr);
                                    let proc_for_menu = proc.clone();
                                    let ent_menu = entity.clone();
                                    let row_bg = if is_sel {
                                        pal.row_selected_bg
                                    } else if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };

                                    h_flex()
                                        .id(("det-row", idx))
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pr(px(SCROLLBAR_GUTTER))
                                        .items_center()
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(pal.divider.alpha(0.45))
                                        .cursor_pointer()
                                        .hover(
                                            |st| if is_sel { st } else { st.bg(pal.row_hover_bg) },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_process_row(
                                                Some(pkey),
                                                Some(pid),
                                                None,
                                                None,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            h_flex()
                                                .w(px(164.0))
                                                .flex_shrink_0()
                                                .px_2()
                                                .gap_1()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(small_icon_slot(icon_img, &pal))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(TypeScale::body())
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(proc.name.clone())),
                                                ),
                                        )
                                        .child(num_cell(60.0, pid.to_string(), pal.text_muted))
                                        .child(text_cell(
                                            96.0,
                                            status_label_i18n(proc.status, lang).to_string(),
                                            pal.text_secondary,
                                        ))
                                        .child(text_cell(108.0, user, pal.text_secondary))
                                        .child(num_cell(
                                            64.0,
                                            format_percent(proc.cpu_percent),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            86.0,
                                            format_memory_compact(proc.memory_private_bytes),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            124.0,
                                            format_memory_compact(proc.memory_working_set_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            76.0,
                                            format_count(u64::from(proc.thread_count)),
                                            pal.text_muted,
                                        ))
                                        .child(num_cell(
                                            108.0,
                                            format_count(u64::from(proc.handle_count)),
                                            pal.text_muted,
                                        ))
                                        .child(num_cell(
                                            96.0,
                                            proc.base_priority.to_string(),
                                            pal.text_muted,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(80.0))
                                                .px_2()
                                                .overflow_hidden()
                                                .text_size(TypeScale::body_sm())
                                                .text_color(pal.text_muted)
                                                .child(ellipsis_text(desc)),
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
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.details_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.details_scroll_handle)),
        )
}

// ============================================================================
// 5. Services
// ============================================================================
