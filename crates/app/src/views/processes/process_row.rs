use gpui::{Context, Entity, IntoElement, MouseButton, MouseDownEvent, div, img, prelude::*, px};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{Icon, IconName, h_flex};
use sys_core::process::{ProcessInfo, ProcessPriority, ProcessStatus, SearchMatchField};

use crate::app::RustMgrApp;
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::{ellipsis_text, ellipsis_text_with_suffix};
use crate::format::{format_memory_compact, format_percent, format_rate, heat_ratio};
use crate::i18n::{Language, status_label_i18n, tr};
use crate::theme::{ProcessColumnVisibility, ProcessColumnWidths, ThemePalette, TypeScale};

use super::SCROLLBAR_GUTTER;
use super::menus::populate_process_menu;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_process_row(
    row_idx: usize,
    proc: ProcessInfo,
    gpu_pct: f32,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    depth: usize,
    has_children: bool,
    expanded: bool,
    search_field: Option<SearchMatchField>,
    anim_progress: f32,
    spawn_flash: f32,
    is_selected: bool,
    system_mem_bytes: u64,
    cw: ProcessColumnWidths,
    vis: ProcessColumnVisibility,
    cur_prio: Option<ProcessPriority>,
    lang: Language,
    entity: Entity<RustMgrApp>,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let key = proc.key();
    let display = proc.display_name().to_string();
    // Only show secondary `.exe` filename when the Name column is wide enough to read comfortably.
    let show_image_sub = cw.name >= 240.0 && !display.eq_ignore_ascii_case(&proc.name);
    let disk_bps = proc.disk_total_bytes_per_sec();

    let base_bg = if is_selected {
        p.row_selected_bg
    } else if spawn_flash > 0.01 {
        p.eco.alpha(0.22 * spawn_flash)
    } else if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };

    let cpu_heat = if proc.pid == 0 {
        None
    } else {
        p.heat_cell_bg(heat_ratio(f64::from(proc.cpu_percent), 35.0))
    };
    let mem_heat = p.heat_cell_bg(heat_ratio(
        proc.memory_private_bytes as f64,
        (system_mem_bytes as f64) * 0.10,
    ));
    let disk_heat = p.heat_cell_bg(heat_ratio(disk_bps as f64, 15.0 * 1024.0 * 1024.0));
    let gpu_heat = p.heat_cell_bg(heat_ratio(f64::from(gpu_pct), 45.0));

    let slide_px = (1.0 - anim_progress.clamp(0.0, 1.0)) * 10.0;
    let indent_px = (depth.min(8) as f32) * 16.0;
    let proc_for_ctx = proc.clone();
    let proc_pid = proc.pid;

    h_flex()
        .id(("proc-row", row_idx))
        .relative()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(base_bg)
        .opacity(anim_progress.clamp(0.15, 1.0))
        .border_b_1()
        .border_color(p.divider.alpha(0.45))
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.select_process_row(Some(key), Some(proc_pid), None, Some(row_idx), cx);
                if ev.click_count >= 2 {
                    this.inspect_selected_process(cx);
                }
            }),
        )
        .child(
            h_flex()
                .items_center()
                .w(px(cw.name))
                .flex_shrink_0()
                .pl(px(12.0 + indent_px + slide_px))
                .pr_2()
                .gap_2()
                .overflow_hidden()
                .when(has_children, |el| {
                    el.child(
                        div()
                            .id(("tree-toggle", row_idx))
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.0))
                            .hover(|st| st.bg(p.elevated_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_tree_node(key, cx);
                            }))
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(11.0))
                                .text_color(p.text_secondary),
                            ),
                    )
                })
                .child(render_icon_slot(icon_img, p))
                .child({
                    let text_color = if proc.status == ProcessStatus::Suspended {
                        p.text_muted
                    } else {
                        p.text_primary
                    };
                    let label_el = if show_image_sub {
                        ellipsis_text_with_suffix(display, proc.name.clone(), p.text_muted)
                    } else {
                        ellipsis_text(display)
                    };
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(TypeScale::body_lg())
                        .text_color(text_color)
                        .child(label_el)
                })
                .when_some(search_field, |el, field| {
                    let s = tr(lang);
                    let tag = match field {
                        SearchMatchField::Name => None,
                        SearchMatchField::Pid => Some("PID"),
                        SearchMatchField::Description => Some(s.search_badge_desc),
                        SearchMatchField::ExePath => Some(s.search_badge_path),
                        SearchMatchField::Port => Some(s.search_badge_port),
                    };
                    el.when_some(tag, |el, t| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .h(px(16.0))
                                .flex()
                                .items_center()
                                .rounded(p.radius_badge)
                                .bg(p.accent_soft)
                                .text_size(TypeScale::caption())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.accent)
                                .child(t),
                        )
                    })
                }),
        )
        .when(vis.pid, |el| {
            el.child(metric_cell(
                cw.pid,
                proc.pid.to_string(),
                None,
                p.text_secondary,
                true,
            ))
        })
        .when(vis.status, |el| {
            el.child(render_status_cell(cw.status, proc.status, lang, p))
        })
        .when(vis.cpu, |el| {
            el.child(metric_cell(
                cw.cpu,
                format_percent(proc.cpu_percent),
                cpu_heat,
                if proc.cpu_percent < 0.05 {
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
                format_memory_compact(proc.memory_private_bytes),
                mem_heat,
                p.text_primary,
                false,
            ))
        })
        .when(vis.disk, |el| {
            el.child(metric_cell(
                cw.disk,
                if disk_bps == 0 {
                    "0 B/s".to_string()
                } else {
                    format_rate(disk_bps)
                },
                disk_heat,
                if disk_bps == 0 {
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
                format_percent(gpu_pct),
                gpu_heat,
                if gpu_pct < 0.05 {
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
                proc.thread_count.to_string(),
                None,
                p.text_secondary,
                false,
            ))
        })
        .child(div().flex_1().min_w_0().h_full())
        .context_menu(move |menu, window, cx| {
            populate_process_menu(
                menu,
                &proc_for_ctx,
                cur_prio,
                lang,
                entity.clone(),
                window,
                cx,
            )
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_exiting_row(
    row_idx: usize,
    proc: ProcessInfo,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    fade: f32,
    _system_mem_bytes: u64,
    cw: ProcessColumnWidths,
    vis: ProcessColumnVisibility,
    lang: Language,
    p: &ThemePalette,
) -> impl IntoElement {
    let s = tr(lang);
    let display = proc.display_name().to_string();
    let disk_bps = proc.disk_total_bytes_per_sec();
    let fade = fade.clamp(0.0, 1.0);

    h_flex()
        .id(("proc-exiting-row", row_idx))
        .relative()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(p.danger.alpha(0.20 * fade))
        .opacity((0.40 + 0.50 * fade).clamp(0.25, 0.95))
        .border_b_1()
        .border_color(p.danger.alpha(0.30 * fade))
        .child(
            h_flex()
                .items_center()
                .w(px(cw.name))
                .flex_shrink_0()
                .pl_3()
                .pr_2()
                .gap_2()
                .overflow_hidden()
                .child(render_icon_slot(icon_img, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(TypeScale::body_lg())
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(display)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .h(px(16.0))
                        .flex()
                        .items_center()
                        .rounded(p.radius_badge)
                        .bg(p.danger.alpha(0.18))
                        .text_size(TypeScale::caption())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.danger)
                        .child(s.badge_exited),
                ),
        )
        .when(vis.pid, |el| {
            el.child(metric_cell(
                cw.pid,
                proc.pid.to_string(),
                None,
                p.text_muted,
                true,
            ))
        })
        .when(vis.status, |el| {
            el.child(metric_cell(
                cw.status,
                s.badge_exited.to_string(),
                None,
                p.danger,
                false,
            ))
        })
        .when(vis.cpu, |el| {
            el.child(metric_cell(
                cw.cpu,
                format_percent(proc.cpu_percent),
                None,
                p.text_muted,
                false,
            ))
        })
        .when(vis.memory, |el| {
            el.child(metric_cell(
                cw.memory,
                format_memory_compact(proc.memory_private_bytes),
                None,
                p.text_muted,
                false,
            ))
        })
        .when(vis.disk, |el| {
            el.child(metric_cell(
                cw.disk,
                if disk_bps == 0 {
                    "0 B/s".to_string()
                } else {
                    format_rate(disk_bps)
                },
                None,
                p.text_muted,
                false,
            ))
        })
        .when(vis.gpu, |el| {
            el.child(metric_cell(
                cw.gpu,
                format_percent(0.0),
                None,
                p.text_muted,
                false,
            ))
        })
        .when(vis.threads, |el| {
            el.child(metric_cell(
                cw.threads,
                proc.thread_count.to_string(),
                None,
                p.text_muted,
                false,
            ))
        })
        .child(div().flex_1().min_w_0().h_full())
}

pub(crate) fn render_icon_slot(
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .flex_shrink_0()
        .map(|el| match icon_img {
            Some(render_img) => el.child(img(render_img).size(px(16.0))),
            None => el.child(
                div()
                    .size(px(14.0))
                    .rounded(px(3.0))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border_subtle),
            ),
        })
}

pub(super) fn render_status_cell(
    width: f32,
    status: ProcessStatus,
    lang: Language,
    p: &ThemePalette,
) -> impl IntoElement {
    let badge = match status {
        ProcessStatus::Running => None,
        ProcessStatus::Suspended => {
            Some((status_label_i18n(status, lang), p.warning, p.warning_soft))
        }
        ProcessStatus::EfficiencyMode => Some((status_label_i18n(status, lang), p.eco, p.eco_soft)),
    };
    h_flex()
        .items_center()
        .justify_end()
        .w(px(width))
        .flex_shrink_0()
        .px_2()
        .h_full()
        .overflow_hidden()
        .when_some(badge, |el, (label, fg, bg)| {
            el.child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .px_1()
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .rounded(p.radius_badge)
                    .bg(bg)
                    .text_size(TypeScale::caption())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(ellipsis_text(label)),
            )
        })
}

pub(crate) fn metric_cell(
    width: f32,
    text: String,
    heat_bg: Option<gpui::Hsla>,
    text_color: gpui::Hsla,
    mono: bool,
) -> impl IntoElement {
    h_flex()
        .items_center()
        .justify_end()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2()
        .overflow_hidden()
        .when_some(heat_bg, |el, bg| el.bg(bg))
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .when(mono, |el| el.font_family(crate::assets::MONO_FONT_FAMILY))
                .font_features(tabular_font_features())
                .text_size(TypeScale::body())
                .text_color(text_color)
                .child(text),
        )
}
