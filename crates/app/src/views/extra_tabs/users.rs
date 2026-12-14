use std::collections::BTreeMap;
use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{ProcessInfo, is_windows_explorer};

use crate::app::{RustMgrApp, ScrollTarget};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ButtonTone, CONTROL_HEIGHT, action_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_memory_compact, format_percent, format_rate};
use crate::i18n::tr;
use crate::theme::TypeScale;
use crate::views::processes::populate_process_menu;

use super::common::*;
use super::*;

pub(crate) enum UserDisplayRow {
    UserHeader {
        key: String,
        label: String,
        session_id: u32,
        process_count: usize,
        expanded: bool,
        total_cpu: f32,
        total_mem: u64,
        total_disk: u64,
        total_gpu: f32,
    },
    Process(usize),
}

/// Builds the visible flat row projection for the `Users` tab (used by rendering & keyboard nav).
#[must_use]
pub(crate) fn visible_user_rows(
    processes: &[ProcessInfo],
    per_gpu: &FxHashMap<u32, f32>,
    query: &str,
    expanded_users: &FxHashSet<String>,
    unknown_user: &str,
) -> (usize, Vec<UserDisplayRow>) {
    let q = query.trim().to_ascii_lowercase();
    let mut groups: BTreeMap<(u32, String), Vec<usize>> = BTreeMap::new();
    for (idx, proc) in processes.iter().enumerate() {
        if proc.pid == 0 {
            continue;
        }
        let user_lbl = proc
            .username
            .as_deref()
            .filter(|u| !u.is_empty())
            .unwrap_or(unknown_user)
            .to_string();
        if !q.is_empty()
            && !user_lbl.to_ascii_lowercase().contains(&q)
            && !proc.display_name().to_ascii_lowercase().contains(&q)
            && !proc.name.to_ascii_lowercase().contains(&q)
        {
            continue;
        }
        groups
            .entry((proc.session_id, user_lbl))
            .or_default()
            .push(idx);
    }

    let user_count = groups.len();
    let mut rows: Vec<UserDisplayRow> = Vec::new();
    for ((session_id, label), mut indices) in groups {
        let key = format!("{session_id}:{label}");
        let expanded = expanded_users.contains(&key) || !q.is_empty();
        let mut total_cpu = 0.0_f32;
        let mut total_mem = 0_u64;
        let mut total_disk = 0_u64;
        let mut total_gpu = 0.0_f32;
        for &i in &indices {
            let pr = &processes[i];
            total_cpu += pr.cpu_percent;
            total_mem = total_mem.saturating_add(pr.memory_private_bytes);
            total_disk = total_disk.saturating_add(
                pr.disk_read_bytes_per_sec
                    .saturating_add(pr.disk_write_bytes_per_sec),
            );
            total_gpu += per_gpu.get(&pr.pid).copied().unwrap_or(0.0);
        }
        rows.push(UserDisplayRow::UserHeader {
            key,
            label,
            session_id,
            process_count: indices.len(),
            expanded,
            total_cpu: total_cpu.min(100.0),
            total_mem,
            total_disk,
            total_gpu: total_gpu.min(100.0),
        });
        if expanded {
            indices.sort_by(|&a, &b| {
                processes[b]
                    .cpu_percent
                    .total_cmp(&processes[a].cpu_percent)
                    .then_with(|| {
                        processes[b]
                            .memory_private_bytes
                            .cmp(&processes[a].memory_private_bytes)
                    })
            });
            for i in indices {
                rows.push(UserDisplayRow::Process(i));
            }
        }
    }
    (user_count, rows)
}

/// Renders the Users tab (`Пользователи`) with expandable per-user process breakdowns.
pub fn render_users_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let per_gpu = &app.snapshot.gpu.per_process_gpu_percent;
    let (user_count, rows) = visible_user_rows(
        &app.snapshot.processes,
        per_gpu,
        app.extra_search_query.as_ref(),
        &app.expanded_users,
        s.users_unknown,
    );

    let row_count = rows.len();
    let selected = app.selected_process_info().cloned();
    let actions = h_flex()
        .items_center()
        .gap_1()
        .when_some(selected, |el, sel| {
            let pid = sel.pid;
            let nm = sel.name.clone();
            if is_windows_explorer(&nm) {
                el.child(
                    action_btn(
                        "users-restart-explorer",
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
                        "users-end-task",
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

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_users,
            s.users_subtitle,
            user_count,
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
                .child(plain_hdr(s.col_user, None, false, &p))
                .child(plain_hdr(s.col_pid, Some(78.0), true, &p))
                .child(plain_hdr(s.col_cpu, Some(82.0), true, &p))
                .child(plain_hdr(s.col_memory, Some(106.0), true, &p))
                .child(plain_hdr(s.col_disk, Some(104.0), true, &p))
                .child(plain_hdr(s.col_gpu, Some(78.0), true, &p)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Users, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "users-list",
                        row_count,
                        cx.processor(move |this, range: Range<usize>, window, cx| {
                            let pal = this.palette.clone();
                            let lang = this.prefs.language;
                            let s = tr(lang);
                            let tnum = tabular_font_features();
                            let entity = cx.entity();
                            range
                                .map(|idx| match &rows[idx] {
                                    UserDisplayRow::UserHeader {
                                        key,
                                        label,
                                        session_id,
                                        process_count,
                                        expanded,
                                        total_cpu,
                                        total_mem,
                                        total_disk,
                                        total_gpu,
                                    } => {
                                        let toggle_key = key.clone();
                                        let chev = if *expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        };
                                        h_flex()
                                            .id(("usr-hdr", idx))
                                            .w_full()
                                            .h(px(ROW_HEIGHT))
                                            .pr(px(SCROLLBAR_GUTTER))
                                            .items_center()
                                            .bg(pal.surface_bg)
                                            .border_b_1()
                                            .border_color(pal.border_subtle)
                                            .cursor_pointer()
                                            .hover(|st| st.bg(pal.row_hover_bg))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this.expanded_users.remove(&toggle_key) {
                                                    this.expanded_users.insert(toggle_key.clone());
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w(px(200.0))
                                                    .px_2()
                                                    .gap_2()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        Icon::new(chev)
                                                            .xsmall()
                                                            .flex_shrink_0()
                                                            .text_color(pal.text_muted),
                                                    )
                                                    .child(
                                                        Icon::new(AppIcon::Users)
                                                            .xsmall()
                                                            .flex_shrink_0()
                                                            .text_color(pal.accent),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .text_size(TypeScale::body_lg())
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(pal.text_primary)
                                                            .child(ellipsis_text(label.clone())),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1()
                                                            .h(px(16.0))
                                                            .flex()
                                                            .items_center()
                                                            .rounded(pal.radius_badge)
                                                            .bg(pal.elevated_bg)
                                                            .font_features(tnum.clone())
                                                            .text_size(TypeScale::caption())
                                                            .text_color(pal.text_muted)
                                                            .child(format!(
                                                                "{} {} · {process_count}",
                                                                s.users_session, session_id
                                                            )),
                                                    ),
                                            )
                                            .child(num_cell(78.0, "—".to_string(), pal.text_muted))
                                            .child(num_cell(
                                                82.0,
                                                format_percent(*total_cpu),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                106.0,
                                                format_memory_compact(*total_mem),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                104.0,
                                                format_rate(*total_disk),
                                                pal.text_secondary,
                                            ))
                                            .child(num_cell(
                                                78.0,
                                                format_percent(*total_gpu),
                                                pal.text_secondary,
                                            ))
                                            .into_any_element()
                                    }
                                    UserDisplayRow::Process(proc_idx) => {
                                        let Some(proc) =
                                            this.snapshot.processes.get(*proc_idx).cloned()
                                        else {
                                            return div().h(px(ROW_HEIGHT)).into_any_element();
                                        };
                                        let pkey = proc.key();
                                        let pid = proc.pid;
                                        let is_sel = this.selected_process == Some(pkey);
                                        let gpu_val = this
                                            .snapshot
                                            .gpu
                                            .per_process_gpu_percent
                                            .get(&pid)
                                            .copied()
                                            .unwrap_or(0.0);
                                        let icon_img = this.resolve_process_icon(&proc, window);
                                        let cur_prio = this
                                            .selected_priority
                                            .filter(|(p, _)| *p == pid)
                                            .map(|(_, pr)| pr);
                                        let proc_for_menu = proc.clone();
                                        let ent_menu = entity.clone();

                                        h_flex()
                                            .id(("usr-proc", idx))
                                            .w_full()
                                            .h(px(ROW_HEIGHT))
                                            .pr(px(SCROLLBAR_GUTTER))
                                            .items_center()
                                            .bg(if is_sel {
                                                pal.row_selected_bg
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .border_b_1()
                                            .border_color(pal.divider.alpha(0.4))
                                            .cursor_pointer()
                                            .hover(|st| {
                                                if is_sel { st } else { st.bg(pal.row_hover_bg) }
                                            })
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
                                                    .flex_1()
                                                    .min_w(px(200.0))
                                                    .pl_6()
                                                    .pr_2()
                                                    .gap_2()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(small_icon_slot(icon_img, &pal))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .text_size(TypeScale::body_lg())
                                                            .text_color(pal.text_primary)
                                                            .child(ellipsis_text(
                                                                proc.display_name().to_string(),
                                                            )),
                                                    ),
                                            )
                                            .child(num_cell(78.0, pid.to_string(), pal.text_muted))
                                            .child(num_cell(
                                                82.0,
                                                format_percent(proc.cpu_percent),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                106.0,
                                                format_memory_compact(proc.memory_private_bytes),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                104.0,
                                                format_rate(
                                                    proc.disk_read_bytes_per_sec.saturating_add(
                                                        proc.disk_write_bytes_per_sec,
                                                    ),
                                                ),
                                                pal.text_secondary,
                                            ))
                                            .child(num_cell(
                                                78.0,
                                                format_percent(gpu_val),
                                                pal.text_secondary,
                                            ))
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
                                    }
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.users_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.users_scroll_handle)),
        )
}

// ============================================================================
// 4. Details (Complete flat table including System Idle Process & System)
// ============================================================================
