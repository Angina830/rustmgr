use std::ops::Range;

use gpui::{
    Context, Entity, IntoElement, MouseButton, MouseDownEvent, Window, div, prelude::*, px,
};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{Icon, IconName, h_flex};
use sys_core::process::{ProcessInfo, ProcessPriority};

use crate::app::RustMgrApp;
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_memory_compact, format_percent, format_rate, heat_ratio};
use crate::i18n::{Language, category_label_i18n};
use crate::process_model::ProcessDisplayRow;
use crate::theme::{ProcessColumnVisibility, ProcessColumnWidths, ThemePalette, TypeScale};

use super::SCROLLBAR_GUTTER;
use super::menus::populate_process_menu;
use super::process_row::{metric_cell, render_exiting_row, render_icon_slot, render_process_row};

pub(super) fn render_visible_rows(
    app: &mut RustMgrApp,
    range: Range<usize>,
    total_mem_bytes: u64,
    cw: ProcessColumnWidths,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> Vec<gpui::AnyElement> {
    let p = app.palette.clone();
    let lang = app.prefs.language;
    let vis = app.prefs.visible_columns;
    let selected_key = app.selected_process;
    let selected_group = app.selected_group_key.clone();
    let selected_prio = app.selected_priority;
    let entity = cx.entity();
    let mut items = Vec::with_capacity(range.end.saturating_sub(range.start));

    for row_idx in range {
        let Some(row) = app.projected.rows.get(row_idx).cloned() else {
            continue;
        };
        let element = match row {
            ProcessDisplayRow::CategoryHeader {
                category,
                group_count,
                process_count,
            } => render_category_row(row_idx, category, group_count, process_count, lang, &p)
                .into_any_element(),
            ProcessDisplayRow::GroupHeader {
                group_key,
                display_name,
                representative_index,
                member_count,
                expanded,
                expand_progress,
                total_cpu_percent,
                total_memory_private_bytes,
                total_disk_bytes_per_sec,
                total_gpu_percent,
                total_threads,
            } => {
                let rep_proc = app.snapshot.processes.get(representative_index).cloned();
                let icon_img = rep_proc
                    .as_ref()
                    .and_then(|pr| app.resolve_process_icon(pr, window));
                let is_group_selected = selected_group.as_deref() == Some(group_key.as_str());
                render_group_row(
                    row_idx,
                    group_key,
                    display_name,
                    rep_proc,
                    icon_img,
                    member_count,
                    expanded,
                    expand_progress,
                    is_group_selected,
                    total_cpu_percent,
                    total_memory_private_bytes,
                    total_disk_bytes_per_sec,
                    total_gpu_percent,
                    total_threads,
                    total_mem_bytes,
                    cw,
                    vis,
                    selected_prio,
                    lang,
                    entity.clone(),
                    &p,
                    cx,
                )
                .into_any_element()
            }
            ProcessDisplayRow::Process {
                index,
                depth,
                has_children,
                expanded,
                search_field,
                anim_progress,
                ..
            } => {
                let Some(proc) = app.snapshot.processes.get(index).cloned() else {
                    continue;
                };
                let gpu_pct = app
                    .snapshot
                    .gpu
                    .per_process_gpu_percent
                    .get(&proc.pid)
                    .copied()
                    .unwrap_or(0.0);
                let icon_img = app.resolve_process_icon(&proc, window);
                let is_selected = selected_group.is_none() && selected_key == Some(proc.key());
                let cur_prio = selected_prio
                    .filter(|(pid, _)| *pid == proc.pid)
                    .map(|(_, pr)| pr);
                let spawn_flash = app.spawn_flash_fraction(proc.key());
                render_process_row(
                    row_idx,
                    proc,
                    gpu_pct,
                    icon_img,
                    depth,
                    has_children,
                    expanded,
                    search_field,
                    anim_progress,
                    spawn_flash,
                    is_selected,
                    total_mem_bytes,
                    cw,
                    vis,
                    cur_prio,
                    lang,
                    entity.clone(),
                    &p,
                    cx,
                )
                .into_any_element()
            }
            ProcessDisplayRow::Exiting { proc, fade } => {
                let icon_img = app.resolve_process_icon(&proc, window);
                render_exiting_row(
                    row_idx,
                    *proc,
                    icon_img,
                    fade,
                    total_mem_bytes,
                    cw,
                    vis,
                    lang,
                    &p,
                )
                .into_any_element()
            }
        };
        items.push(element);
    }
    items
}

pub(super) fn render_category_row(
    row_idx: usize,
    category: sys_core::process::ProcessCategory,
    group_count: usize,
    process_count: usize,
    lang: Language,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .id(("cat-row", row_idx))
        .items_center()
        .gap_2()
        .h(p.row_height)
        .w_full()
        .px_3()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(p.header_bg.alpha(0.78))
        .border_b_1()
        .border_color(p.divider)
        .child(
            div()
                .text_size(TypeScale::body_sm())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text_secondary)
                .child(category_label_i18n(category, lang)),
        )
        .child(
            div()
                .font_features(tabular_font_features())
                .text_size(TypeScale::body_sm())
                .text_color(p.text_muted)
                .child(format!("{group_count} ({process_count})")),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_group_row(
    row_idx: usize,
    group_key: String,
    display_name: String,
    rep_proc: Option<ProcessInfo>,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    member_count: usize,
    expanded: bool,
    expand_progress: f32,
    is_selected: bool,
    total_cpu: f32,
    total_mem: u64,
    total_disk: u64,
    total_gpu: f32,
    total_threads: u32,
    system_mem_bytes: u64,
    cw: ProcessColumnWidths,
    vis: ProcessColumnVisibility,
    selected_prio: Option<(u32, ProcessPriority)>,
    lang: Language,
    entity: Entity<RustMgrApp>,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let base_bg = if is_selected {
        p.row_selected_bg
    } else if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };
    let cpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_cpu), 45.0));
    let mem_heat = p.heat_cell_bg(heat_ratio(
        total_mem as f64,
        (system_mem_bytes as f64) * 0.12,
    ));
    let disk_heat = p.heat_cell_bg(heat_ratio(total_disk as f64, 20.0 * 1024.0 * 1024.0));
    let gpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_gpu), 50.0));

    let toggle_key_chevron = group_key.clone();
    let toggle_key_dbl = group_key.clone();
    let select_group_key = group_key.clone();
    let rep_key = rep_proc.as_ref().map(ProcessInfo::key);
    let rep_pid = rep_proc.as_ref().map(|pr| pr.pid);
    // Smoothly rotate chevron 0° -> 90° during group expansion/collapse!
    let chevron_radians = gpui::radians(expand_progress * std::f32::consts::FRAC_PI_2);

    let row = h_flex()
        .id(("group-row", row_idx))
        .relative()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(base_bg)
        .border_b_1()
        .border_color(p.divider.alpha(0.55))
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(3.0))
                    .bottom(px(3.0))
                    .w(px(2.5))
                    .rounded_r(px(2.0))
                    .bg(p.accent),
            )
        })
        .cursor_pointer()
        .hover(|st| {
            if is_selected {
                st
            } else {
                st.bg(p.row_hover_bg)
            }
        })
        // Single-click selects the main/root process of the group; double-click expands/collapses!
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.select_process_row(
                    rep_key,
                    rep_pid,
                    Some(select_group_key.clone()),
                    Some(row_idx),
                    cx,
                );
                if ev.click_count >= 2 {
                    this.toggle_group_expanded(toggle_key_dbl.clone(), cx);
                }
            }),
        )
        .child(
            h_flex()
                .items_center()
                .w(px(cw.name))
                .flex_shrink_0()
                .pl_2()
                .pr_2()
                .gap_1()
                .overflow_hidden()
                // Dedicated disclosure chevron button (click toggles expand without interfering with selection)
                .child(
                    div()
                        .id(("group-chevron", row_idx))
                        .size(px(18.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .hover(|st| st.bg(p.elevated_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_group_expanded(toggle_key_chevron.clone(), cx);
                        }))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(12.0))
                                .rotate(chevron_radians)
                                .text_color(if expanded { p.accent } else { p.text_muted }),
                        ),
                )
                .child(render_icon_slot(icon_img, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(TypeScale::body_lg())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(ellipsis_text(display_name)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_font_features())
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_muted)
                        .child(format!("({member_count})")),
                ),
        )
        .when(vis.pid, |el| {
            el.child(metric_cell(
                cw.pid,
                rep_pid.map_or_else(|| "—".to_string(), |id| id.to_string()),
                None,
                p.text_muted,
                true,
            ))
        })
        .when(vis.status, |el| {
            el.child(metric_cell(
                cw.status,
                String::new(),
                None,
                p.text_muted,
                false,
            ))
        })
        .when(vis.cpu, |el| {
            el.child(metric_cell(
                cw.cpu,
                format_percent(total_cpu),
                cpu_heat,
                if total_cpu < 0.05 {
                    p.text_muted
                } else {
                    p.text_primary
                },
                false,
            ))
        })
        .when(vis.memory, |el| {
            el.child(metric_cell(
                cw.memory,
                format_memory_compact(total_mem),
                mem_heat,
                p.text_primary,
                false,
            ))
        })
        .when(vis.disk, |el| {
            el.child(metric_cell(
                cw.disk,
                if total_disk == 0 {
                    "0 B/s".to_string()
                } else {
                    format_rate(total_disk)
                },
                disk_heat,
                if total_disk == 0 {
                    p.text_muted
                } else {
                    p.text_primary
                },
                false,
            ))
        })
        .when(vis.gpu, |el| {
            el.child(metric_cell(
                cw.gpu,
                format_percent(total_gpu),
                gpu_heat,
                if total_gpu < 0.05 {
                    p.text_muted
                } else {
                    p.text_primary
                },
                false,
            ))
        })
        .when(vis.threads, |el| {
            el.child(metric_cell(
                cw.threads,
                total_threads.to_string(),
                None,
                p.text_secondary,
                false,
            ))
        })
        .child(div().flex_1().min_w_0().h_full());

    row.context_menu(move |menu, window, cx| {
        if let Some(ref rep) = rep_proc {
            let cur_prio = selected_prio
                .filter(|(pid, _)| *pid == rep.pid)
                .map(|(_, pr)| pr);
            populate_process_menu(menu, rep, cur_prio, lang, entity.clone(), window, cx)
        } else {
            menu
        }
    })
}
