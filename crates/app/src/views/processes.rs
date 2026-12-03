//! Processes workspace: Grouped / Flat / PPID-Tree views, live fuzzy search,
//! virtualized `uniform_list` with custom scrollbar, executable icons, heat-mapped cells,
//! right-click context menu, CPU Affinity modal, and Selected Process Details strip.

use std::ops::Range;

use gpui::{
    ClipboardItem, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div, img, point, prelude::*, px,
    uniform_list,
};
use sys_core::process::{
    ProcessInfo, ProcessSortColumn, ProcessStatus, SearchMatchField, SortDirection,
};

use crate::app::RustMgrApp;
use crate::format::{
    ALL_PRIORITIES, category_label, format_bytes, format_count, format_memory_compact,
    format_percent, format_percent_int, format_rate, heat_ratio, priority_label, status_label,
};
use crate::process_model::{
    ProcessDisplayRow, ProcessViewMode, UiSortColumn, clamp_popup_position,
};
use crate::theme::ThemePalette;

const COL_PID: f32 = 56.0;
const COL_STATUS: f32 = 76.0;
const COL_CPU: f32 = 72.0;
const COL_MEMORY: f32 = 88.0;
const COL_DISK: f32 = 88.0;
const COL_GPU: f32 = 64.0;
const COL_THREADS: f32 = 62.0;
const TABLE_RIGHT_PAD: f32 = 12.0;
const SCROLLBAR_WIDTH: Pixels = px(7.0);

type AppActionCallback = Box<dyn Fn(&mut RustMgrApp, &mut Context<RustMgrApp>)>;

/// Renders the entire Processes tab.
pub fn render_processes_view(
    app: &mut RustMgrApp,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = app.palette.clone();
    let row_count = app.projected.rows.len();
    let total_mem = app.snapshot.memory.total_physical_bytes.max(1);

    div()
        .flex()
        .flex_col()
        .size_full()
        .p(p.panel_gap)
        .gap(p.panel_gap)
        .overflow_hidden()
        .child(render_toolbar(app, &p, cx))
        .child(
            // Main virtualized table card
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .rounded(p.radius_card)
                .bg(p.panel_bg)
                .border_1()
                .border_color(p.border_specular)
                .shadow(p.card_shadow.clone())
                .overflow_hidden()
                .child(render_table_header(app, &p, cx))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            uniform_list(
                                "process-uniform-list",
                                row_count,
                                cx.processor(move |this, range: Range<usize>, window, cx| {
                                    render_visible_rows(this, range, total_mem, window, cx)
                                }),
                            )
                            .size_full()
                            .track_scroll(app.scroll_handle.clone()),
                        )
                        .child(render_scrollbar(app, &p, window, cx)),
                ),
        )
        .when(app.show_details_strip, |el| {
            el.child(render_selected_details_strip(app, &p, cx))
        })
}

fn render_toolbar(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let selected = app.selected_process_info().cloned();
    let is_searching = !app.search_query.trim().is_empty();
    let count_badge = if is_searching {
        format!(
            "{} / {} matches",
            app.projected.matched_process_count, app.projected.total_process_count
        )
    } else {
        format!("{} processes", app.projected.total_process_count)
    };

    let action_btn = |id: &'static str,
                      label: &'static str,
                      enabled: bool,
                      danger: bool,
                      on_click: AppActionCallback| {
        let fg = if !enabled {
            p.text_muted.alpha(0.55)
        } else if danger {
            p.danger
        } else {
            p.text_primary
        };
        let bg = if !enabled {
            p.input_bg.alpha(0.5)
        } else if danger {
            p.danger_soft
        } else {
            p.elevated_bg
        };
        let border = if !enabled {
            p.border_subtle
        } else if danger {
            p.danger.alpha(0.5)
        } else {
            p.border_strong
        };

        div()
            .id(id)
            .px_2p5()
            .h(px(28.0))
            .flex()
            .items_center()
            .rounded(p.radius_control)
            .bg(bg)
            .border_1()
            .border_color(border)
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(fg)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| {
                        if danger {
                            s.bg(p.danger.alpha(0.32))
                        } else {
                            s.bg(p.row_hover_bg).border_color(p.accent_border)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_click(this, cx);
                    }))
            })
            .child(label)
    };

    let sel_for_kill = selected.clone();
    let sel_for_suspend = selected.clone();
    let sel_for_eco = selected.clone();
    let sel_for_aff = selected.clone();
    let sel_for_loc = selected.clone();
    let is_suspended = selected
        .as_ref()
        .is_some_and(|s| s.status == ProcessStatus::Suspended);
    let is_eco = selected
        .as_ref()
        .is_some_and(|s| s.status == ProcessStatus::EfficiencyMode);
    let has_exe_path = selected
        .as_ref()
        .and_then(|s| s.metadata.as_deref())
        .and_then(|m| m.exe_path.as_ref())
        .is_some();

    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(p.radius_card)
        .bg(p.card_surface())
        .border_1()
        .border_color(p.border_specular)
        .shadow(p.card_shadow.clone())
        .child(
            // Left: View mode switcher + Search bar + count pill
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(360.0))
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_shrink_0()
                        .p(px(2.0))
                        .gap(px(2.0))
                        .rounded(p.radius_control)
                        .bg(p.input_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .children(ProcessViewMode::ALL.into_iter().map(|mode| {
                            let active = app.view_mode == mode && !is_searching;
                            let id = match mode {
                                ProcessViewMode::Grouped => "mode-grouped",
                                ProcessViewMode::Flat => "mode-flat",
                                ProcessViewMode::Tree => "mode-tree",
                            };
                            div()
                                .id(id)
                                .px_2()
                                .py(px(3.5))
                                .rounded(px((f32::from(p.radius_control) - 2.0).max(2.0)))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .bg(if active {
                                    p.accent_soft
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_color(if active {
                                    p.accent
                                } else {
                                    p.text_secondary
                                })
                                .hover(|s| {
                                    if active {
                                        s
                                    } else {
                                        s.bg(p.row_hover_bg).text_color(p.text_primary)
                                    }
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_view_mode(mode, cx);
                                }))
                                .child(mode.label())
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.0))
                        .max_w(px(290.0))
                        .child(app.search_input.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_2()
                        .py(px(3.0))
                        .rounded(p.radius_badge)
                        .bg(p.elevated_bg)
                        .font_family(p.font_mono)
                        .text_size(px(11.0))
                        .text_color(if is_searching {
                            p.accent
                        } else {
                            p.text_muted
                        })
                        .child(count_badge),
                ),
        )
        .child(
            // Right: Quick process control buttons for selected row
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(action_btn(
                    "quick-kill",
                    "End Task",
                    selected.is_some(),
                    true,
                    Box::new(move |this, cx| {
                        if let Some(s) = &sel_for_kill {
                            this.action_kill(s.pid, s.name.clone(), cx);
                        }
                    }),
                ))
                .child(action_btn(
                    "quick-suspend",
                    if is_suspended { "Resume" } else { "Suspend" },
                    selected.is_some(),
                    false,
                    Box::new(move |this, cx| {
                        if let Some(s) = &sel_for_suspend {
                            this.action_toggle_suspend(
                                s.pid,
                                s.name.clone(),
                                s.status == ProcessStatus::Suspended,
                                cx,
                            );
                        }
                    }),
                ))
                .child(action_btn(
                    "quick-eco",
                    if is_eco { "Eco: On" } else { "Eco Mode" },
                    selected.is_some(),
                    false,
                    Box::new(move |this, cx| {
                        if let Some(s) = &sel_for_eco {
                            this.action_toggle_eco(
                                s.pid,
                                s.name.clone(),
                                s.status == ProcessStatus::EfficiencyMode,
                                cx,
                            );
                        }
                    }),
                ))
                .child(action_btn(
                    "quick-affinity",
                    "Affinity",
                    selected.is_some(),
                    false,
                    Box::new(move |this, cx| {
                        if let Some(s) = &sel_for_aff {
                            this.open_affinity_modal(s.pid, s.name.clone(), cx);
                        }
                    }),
                ))
                .child(action_btn(
                    "quick-folder",
                    "Folder",
                    has_exe_path,
                    false,
                    Box::new(move |this, cx| {
                        if let Some(s) = &sel_for_loc {
                            let path = s.metadata.as_deref().and_then(|m| m.exe_path.clone());
                            this.action_open_location(path, s.name.clone(), cx);
                        }
                    }),
                ))
                .child(
                    div()
                        .id("toggle-details-strip")
                        .px_2()
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .rounded(p.radius_control)
                        .bg(if app.show_details_strip {
                            p.accent_soft
                        } else {
                            p.input_bg
                        })
                        .border_1()
                        .border_color(if app.show_details_strip {
                            p.accent_border
                        } else {
                            p.border_subtle
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if app.show_details_strip {
                            p.accent
                        } else {
                            p.text_muted
                        })
                        .hover(|s| s.bg(p.row_hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_details_strip = !this.show_details_strip;
                            cx.notify();
                        }))
                        .child(if app.show_details_strip { "Info ▾" } else { "Info ▴" }),
                ),
        )
}

fn render_table_header(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let snap = &app.snapshot;
    let sort_col = app.sort_column;
    let sort_dir = app.sort_direction;

    let arrow = |col: UiSortColumn| -> &'static str {
        if sort_col == col {
            match sort_dir {
                SortDirection::Ascending => " ▲",
                SortDirection::Descending => " ▼",
            }
        } else {
            ""
        }
    };

    let header_cell = |id: &'static str,
                       width: f32,
                       label: &'static str,
                       summary: Option<String>,
                       col: UiSortColumn| {
        let is_sorted = col == sort_col;
        let arrow_str = arrow(col);
        div()
            .id(id)
            .flex()
            .flex_col()
            .justify_center()
            .items_end()
            .w(px(width))
            .flex_shrink_0()
            .px_1p5()
            .h_full()
            .border_l_1()
            .border_color(p.divider)
            .cursor_pointer()
            .hover(|s| s.bg(p.row_hover_bg))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_sort(col, cx);
            }))
            .when_some(summary, |el, sum| {
                el.child(
                    div()
                        .font_family(p.font_mono)
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if is_sorted { p.accent } else { p.text_primary })
                        .child(sum),
                )
            })
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if is_sorted { p.accent } else { p.text_muted })
                    .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                    .child(format!("{label}{arrow_str}")),
            )
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(44.0))
        .pr(px(TABLE_RIGHT_PAD))
        .bg(p.header_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .id("hdr-name")
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(140.0))
                .h_full()
                .px_3()
                .cursor_pointer()
                .hover(|s| s.bg(p.row_hover_bg))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_sort(UiSortColumn::Core(ProcessSortColumn::Name), cx);
                }))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if sort_col == UiSortColumn::Core(ProcessSortColumn::Name) {
                            p.accent
                        } else {
                            p.text_secondary
                        })
                        .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                        .child(format!(
                            "Name{}",
                            arrow(UiSortColumn::Core(ProcessSortColumn::Name))
                        )),
                ),
        )
        .child(header_cell(
            "hdr-pid",
            COL_PID,
            "PID",
            None,
            UiSortColumn::Core(ProcessSortColumn::Pid),
        ))
        .child(header_cell(
            "hdr-status",
            COL_STATUS,
            "Status",
            None,
            UiSortColumn::Core(ProcessSortColumn::Status),
        ))
        .child(header_cell(
            "hdr-cpu",
            COL_CPU,
            "CPU",
            Some(format_percent_int(snap.cpu.total_percent)),
            UiSortColumn::Core(ProcessSortColumn::Cpu),
        ))
        .child(header_cell(
            "hdr-mem",
            COL_MEMORY,
            "Memory",
            Some(format_percent_int(snap.memory.usage_percent)),
            UiSortColumn::Core(ProcessSortColumn::MemoryPrivate),
        ))
        .child(header_cell(
            "hdr-disk",
            COL_DISK,
            "Disk",
            Some(format_percent_int(snap.disk.total_active_percent)),
            UiSortColumn::Core(ProcessSortColumn::DiskTotal),
        ))
        .child(header_cell(
            "hdr-gpu",
            COL_GPU,
            "GPU",
            Some(format_percent_int(snap.gpu.overall_percent)),
            UiSortColumn::Gpu,
        ))
        .child(header_cell(
            "hdr-threads",
            COL_THREADS,
            "Threads",
            None,
            UiSortColumn::Core(ProcessSortColumn::Threads),
        ))
}

fn render_visible_rows(
    app: &mut RustMgrApp,
    range: Range<usize>,
    total_mem_bytes: u64,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> Vec<gpui::AnyElement> {
    let p = app.palette.clone();
    let selected_key = app.selected_process;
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
            } => render_category_row(row_idx, category, group_count, process_count, &p)
                .into_any_element(),
            ProcessDisplayRow::GroupHeader {
                group_key,
                display_name,
                representative_index,
                member_count,
                expanded,
                total_cpu_percent,
                total_memory_private_bytes,
                total_disk_bytes_per_sec,
                total_gpu_percent,
                total_threads,
            } => {
                let rep_proc = app.snapshot.processes.get(representative_index).cloned();
                let icon_img = rep_proc
                    .as_ref()
                    .and_then(|pr| pr.metadata.as_deref())
                    .and_then(|m| m.icon.as_ref())
                    .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
                render_group_row(
                    row_idx,
                    group_key,
                    display_name,
                    rep_proc,
                    icon_img,
                    member_count,
                    expanded,
                    total_cpu_percent,
                    total_memory_private_bytes,
                    total_disk_bytes_per_sec,
                    total_gpu_percent,
                    total_threads,
                    total_mem_bytes,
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
                let icon_img = proc
                    .metadata
                    .as_deref()
                    .and_then(|m| m.icon.as_ref())
                    .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
                let is_selected = selected_key == Some(proc.key());
                render_process_row(
                    row_idx,
                    proc,
                    gpu_pct,
                    icon_img,
                    depth,
                    has_children,
                    expanded,
                    search_field,
                    is_selected,
                    total_mem_bytes,
                    &p,
                    cx,
                )
                .into_any_element()
            }
        };
        items.push(element);
    }
    items
}

fn render_category_row(
    row_idx: usize,
    category: sys_core::process::ProcessCategory,
    group_count: usize,
    process_count: usize,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .id(("cat-row", row_idx))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .h(p.row_height)
        .w_full()
        .px_3()
        .pr(px(14.0))
        .bg(p.header_bg.alpha(0.75))
        .border_b_1()
        .border_color(p.divider)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.accent)
                        .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                        .child(category_label(category)),
                )
                .child(
                    div()
                        .font_family(p.font_mono)
                        .text_size(px(10.5))
                        .text_color(p.text_muted)
                        .child(format!("{group_count} groups · {process_count} proc")),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_group_row(
    row_idx: usize,
    group_key: String,
    display_name: String,
    rep_proc: Option<ProcessInfo>,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    member_count: usize,
    expanded: bool,
    total_cpu: f32,
    total_mem: u64,
    total_disk: u64,
    total_gpu: f32,
    total_threads: u32,
    system_mem_bytes: u64,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let base_bg = if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };
    let cpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_cpu), 45.0));
    let mem_heat = p.heat_cell_bg(heat_ratio(total_mem as f64, (system_mem_bytes as f64) * 0.12));
    let disk_heat = p.heat_cell_bg(heat_ratio(total_disk as f64, 20.0 * 1024.0 * 1024.0));
    let gpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_gpu), 50.0));
    let toggle_key = group_key.clone();
    let rep_for_right_click = rep_proc.clone();

    div()
        .id(("group-row", row_idx))
        .flex()
        .flex_row()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(TABLE_RIGHT_PAD))
        .bg(base_bg)
        .border_b_1()
        .border_color(p.divider.alpha(0.55))
        .cursor_pointer()
        .hover(|s| s.bg(p.row_hover_bg))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.context_menu = None;
            this.toggle_group_expanded(toggle_key.clone(), cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if let Some(rep) = &rep_for_right_click {
                    this.open_context_menu(rep, ev.position, cx);
                }
            }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(140.0))
                .px_2p5()
                .gap_2()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(14.0))
                        .text_size(px(10.5))
                        .text_color(p.text_muted)
                        .child(if expanded { "▾" } else { "▸" }),
                )
                .child(render_icon_slot(icon_img, p))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(display_name),
                )
                .child(
                    div()
                        .px_1p5()
                        .py(px(0.5))
                        .rounded(p.radius_badge)
                        .bg(p.elevated_bg)
                        .font_family(p.font_mono)
                        .text_size(px(10.0))
                        .text_color(p.text_secondary)
                        .child(format!("{member_count}")),
                ),
        )
        .child(metric_cell(COL_PID, "—".to_string(), None, p.text_muted, p))
        .child(metric_cell(COL_STATUS, String::new(), None, p.text_muted, p))
        .child(metric_cell(
            COL_CPU,
            format_percent(total_cpu),
            cpu_heat,
            p.text_primary,
            p,
        ))
        .child(metric_cell(
            COL_MEMORY,
            format_memory_compact(total_mem),
            mem_heat,
            p.text_primary,
            p,
        ))
        .child(metric_cell(
            COL_DISK,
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
            p,
        ))
        .child(metric_cell(
            COL_GPU,
            format_percent(total_gpu),
            gpu_heat,
            if total_gpu < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            p,
        ))
        .child(metric_cell(
            COL_THREADS,
            total_threads.to_string(),
            None,
            p.text_secondary,
            p,
        ))
}

#[allow(clippy::too_many_arguments)]
fn render_process_row(
    row_idx: usize,
    proc: ProcessInfo,
    gpu_pct: f32,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    depth: usize,
    has_children: bool,
    expanded: bool,
    search_field: Option<SearchMatchField>,
    is_selected: bool,
    system_mem_bytes: u64,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let key = proc.key();
    let display = proc.display_name().to_string();
    let show_image_sub = !display.eq_ignore_ascii_case(&proc.name);
    let disk_bps = proc.disk_total_bytes_per_sec();

    let base_bg = if is_selected {
        p.row_selected_bg
    } else if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };

    // PID 0 ("System Idle Process") holds unused CPU capacity — do not heat-shade it as danger.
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

    let indent_px = (depth.min(8) as f32) * 16.0;
    let proc_for_ctx = proc.clone();

    div()
        .id(("proc-row", row_idx))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(TABLE_RIGHT_PAD))
        .bg(base_bg)
        .border_b_1()
        .border_color(p.divider.alpha(0.45))
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(2.0))
                    .bottom(px(2.0))
                    .w(px(2.5))
                    .rounded_r(px(2.0))
                    .bg(p.accent),
            )
        })
        .cursor_pointer()
        .hover(|s| {
            if is_selected {
                s
            } else {
                s.bg(p.row_hover_bg)
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.selected_process = Some(key);
            this.context_menu = None;
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.open_context_menu(&proc_for_ctx, ev.position, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(140.0))
                .pl(px(10.0 + indent_px))
                .pr_2()
                .gap_2()
                .overflow_hidden()
                .when(has_children, |el| {
                    el.child(
                        div()
                            .id(("tree-toggle", row_idx))
                            .w(px(16.0))
                            .h(px(18.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.0))
                            .text_size(px(10.5))
                            .text_color(p.text_secondary)
                            .hover(|s| s.bg(p.elevated_bg).text_color(p.text_primary))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_tree_node(key, cx);
                            }))
                            .child(if expanded { "▾" } else { "▸" }),
                    )
                })
                .when(!has_children && depth > 0, |el| {
                    el.child(
                        div()
                            .w(px(12.0))
                            .text_size(px(10.0))
                            .text_color(p.border_strong)
                            .child("└"),
                    )
                })
                .child(render_icon_slot(icon_img, p))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_1p5()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(if proc.status == ProcessStatus::Suspended {
                                    p.text_muted
                                } else {
                                    p.text_primary
                                })
                                .child(display),
                        )
                        .when(show_image_sub, |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .font_family(p.font_mono)
                                    .text_size(px(10.5))
                                    .text_color(p.text_muted)
                                    .child(proc.name.clone()),
                            )
                        }),
                )
                .when_some(search_field, |el, field| {
                    let tag = match field {
                        SearchMatchField::Name => None,
                        SearchMatchField::Pid => Some("PID"),
                        SearchMatchField::Description => Some("DESC"),
                        SearchMatchField::ExePath => Some("PATH"),
                    };
                    el.when_some(tag, |el, t| {
                        el.child(
                            div()
                                .px_1()
                                .rounded(p.radius_badge)
                                .bg(p.accent_soft)
                                .font_family(p.font_mono)
                                .text_size(px(9.5))
                                .text_color(p.accent)
                                .child(t),
                        )
                    })
                }),
        )
        .child(metric_cell(
            COL_PID,
            proc.pid.to_string(),
            None,
            p.text_secondary,
            p,
        ))
        .child(render_status_cell(proc.status, p))
        .child(metric_cell(
            COL_CPU,
            format_percent(proc.cpu_percent),
            cpu_heat,
            if proc.cpu_percent < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            p,
        ))
        .child(metric_cell(
            COL_MEMORY,
            format_memory_compact(proc.memory_private_bytes),
            mem_heat,
            p.text_primary,
            p,
        ))
        .child(metric_cell(
            COL_DISK,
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
            p,
        ))
        .child(metric_cell(
            COL_GPU,
            format_percent(gpu_pct),
            gpu_heat,
            if gpu_pct < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            p,
        ))
        .child(metric_cell(
            COL_THREADS,
            proc.thread_count.to_string(),
            None,
            p.text_secondary,
            p,
        ))
}

fn render_icon_slot(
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

fn render_status_cell(status: ProcessStatus, p: &ThemePalette) -> impl IntoElement {
    let badge = match status {
        ProcessStatus::Running => None,
        ProcessStatus::Suspended => Some((status_label(status), p.warning, p.warning_soft)),
        ProcessStatus::EfficiencyMode => Some(("Eco", p.eco, p.eco_soft)),
    };
    div()
        .flex()
        .items_center()
        .justify_end()
        .w(px(COL_STATUS))
        .flex_shrink_0()
        .px_2()
        .h_full()
        .when_some(badge, |el, (label, fg, bg)| {
            el.child(
                div()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(p.radius_badge)
                    .bg(bg)
                    .text_size(px(10.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(label),
            )
        })
}

fn metric_cell(
    width: f32,
    text: String,
    heat_bg: Option<gpui::Hsla>,
    text_color: gpui::Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_end()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_1p5()
        .when_some(heat_bg, |el, bg| el.bg(bg))
        .font_family(p.font_mono)
        .text_size(px(11.5))
        .text_color(text_color)
        .child(text)
}

fn render_scrollbar(
    app: &RustMgrApp,
    p: &ThemePalette,
    _window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let state = app.scroll_handle.0.borrow();
    let bounds = state.base_handle.bounds();
    let table_height = bounds.size.height;
    let content_height = state.last_item_size.unwrap_or_default().contents.height;
    let scroll_y = state.base_handle.offset().y;
    let base_handle = state.base_handle.clone();
    drop(state);

    if table_height <= px(10.0) || content_height <= table_height {
        return div().id("proc-scrollbar-hidden");
    }

    let table_h = f32::from(table_height);
    let content_h = f32::from(content_height);
    let max_scroll_f = (content_h - table_h).max(1.0);
    let thumb_h = ((table_h / content_h) * table_h).clamp(32.0, (table_h - 8.0).max(32.0));
    let track_h = (table_h - thumb_h - 8.0).max(1.0);
    let ratio = (-f32::from(scroll_y) / max_scroll_f).clamp(0.0, 1.0);
    let top_px = 4.0 + ratio * track_h;
    let dragging = app.scrollbar_drag_y.is_some();

    let entity = cx.entity();
    let base_for_track = base_handle.clone();
    div()
        .id("proc-scrollbar-track")
        .occlude()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(TABLE_RIGHT_PAD))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let local_y = f32::from(ev.position.y) - f32::from(bounds.origin.y);
                if local_y >= top_px && local_y <= top_px + thumb_h {
                    this.scrollbar_drag_y = Some(px(local_y - top_px));
                } else {
                    // Click on track: jump thumb center directly to click position and start dragging.
                    let target_ratio = ((local_y - thumb_h * 0.5 - 4.0) / track_h).clamp(0.0, 1.0);
                    base_for_track.set_offset(point(px(0.0), px(-(target_ratio * max_scroll_f))));
                    this.scrollbar_drag_y = Some(px(thumb_h * 0.5));
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("proc-scrollbar-thumb")
                .absolute()
                .top(px(top_px))
                .right(px(2.5))
                .w(SCROLLBAR_WIDTH)
                .h(px(thumb_h))
                .rounded_full()
                .bg(if dragging {
                    p.accent.alpha(0.9)
                } else {
                    p.border_strong.alpha(0.75)
                })
                .hover(|s| s.bg(p.accent.alpha(0.85))),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |_: &MouseUpEvent, phase, _, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            if entity.read(cx).scrollbar_drag_y.is_some() {
                                entity.update(cx, |this, cx| {
                                    this.scrollbar_drag_y = None;
                                    cx.notify();
                                });
                            }
                        }
                    });
                    window.on_mouse_event({
                        let entity = entity.clone();
                        let base_handle = base_handle.clone();
                        move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase != DispatchPhase::Bubble || !ev.dragging() {
                                return;
                            }
                            let Some(drag_offset) = entity.read(cx).scrollbar_drag_y else {
                                return;
                            };
                            let rel_y = (f32::from(ev.position.y)
                                - f32::from(bounds.origin.y)
                                - f32::from(drag_offset)
                                - 4.0)
                                / track_h;
                            let next_y = -(rel_y.clamp(0.0, 1.0) * max_scroll_f);
                            base_handle.set_offset(point(px(0.0), px(next_y)));
                            cx.notify(entity.entity_id());
                        }
                    });
                },
            )
            .size_full(),
        )
}

fn render_selected_details_strip(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let Some(proc) = app.selected_process_info().cloned() else {
        return div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(46.0))
            .px_3p5()
            .rounded(p.radius_card)
            .bg(p.card_surface())
            .border_1()
            .border_color(p.border_subtle)
            .text_size(px(12.0))
            .text_color(p.text_muted)
            .child("Select any process to inspect details, or right-click a row for Kill, Kill Tree, Suspend, Priority, Affinity & Efficiency Mode.");
    };

    let meta = proc.metadata.as_deref();
    let exe_str = meta
        .and_then(|m| m.exe_path.as_ref())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "Path protected / unavailable".to_string());
    let company = meta
        .and_then(|m| m.company_name.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("—");
    let version = meta
        .and_then(|m| m.file_version.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("—");

    let kv = |label: &'static str, val: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(p.text_muted)
                    .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                    .child(label),
            )
            .child(
                div()
                    .font_family(p.font_mono)
                    .text_size(px(11.5))
                    .text_color(p.text_primary)
                    .child(val),
            )
    };

    let pid = proc.pid;
    let name_for_tree = proc.name.clone();
    let path_for_copy = exe_str.clone();

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3p5()
        .py_2p5()
        .rounded(p.radius_card)
        .bg(p.card_surface())
        .border_1()
        .border_color(p.border_specular)
        .shadow(p.card_shadow.clone())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(proc.display_name().to_string()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(p.font_mono)
                                .text_size(px(11.0))
                                .text_color(p.accent)
                                .child(format!("PID {} · PPID {}", proc.pid, proc.parent_pid)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(p.font_mono)
                                .text_size(px(11.0))
                                .text_color(p.text_muted)
                                .child(exe_str),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .id("detail-copy-path")
                                .px_2()
                                .py(px(2.5))
                                .rounded(p.radius_control)
                                .bg(p.elevated_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        path_for_copy.clone(),
                                    ));
                                    this.show_toast("Copied executable path", false, cx);
                                }))
                                .child("Copy Path"),
                        )
                        .child(
                            div()
                                .id("detail-kill-tree")
                                .px_2()
                                .py(px(2.5))
                                .rounded(p.radius_control)
                                .bg(p.danger_soft)
                                .border_1()
                                .border_color(p.danger.alpha(0.5))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(p.danger)
                                .hover(|s| s.bg(p.danger.alpha(0.32)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.action_kill_tree(pid, name_for_tree.clone(), cx);
                                }))
                                .child("End Tree"),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_5()
                .child(kv("PRIVATE RAM", format_bytes(proc.memory_private_bytes)))
                .child(kv("WORKING SET", format_bytes(proc.memory_working_set_bytes)))
                .child(kv("PEAK WS", format_bytes(proc.memory_peak_working_set_bytes)))
                .child(kv("COMMIT", format_bytes(proc.memory_commit_bytes)))
                .child(kv("TOTAL READ", format_bytes(proc.total_read_bytes)))
                .child(kv("TOTAL WRITE", format_bytes(proc.total_write_bytes)))
                .child(kv("HANDLES", format_count(u64::from(proc.handle_count))))
                .child(kv("THREADS", proc.thread_count.to_string()))
                .child(kv("BASE PRIO", proc.base_priority.to_string()))
                .child(kv("SESSION", proc.session_id.to_string()))
                .child(kv("PUBLISHER", company.to_string()))
                .child(kv("VERSION", version.to_string())),
        )
}

/// Renders the floating right-click process context menu when open.
pub fn render_context_menu(
    app: &RustMgrApp,
    window: &Window,
    cx: &mut Context<RustMgrApp>,
) -> Option<impl IntoElement + use<>> {
    let menu = app.context_menu.as_ref()?.clone();
    let p = &app.palette;
    let vp = window.viewport_size();
    let vp_h = f32::from(vp.height);
    let popup_w = 256.0_f32;
    let max_popup_h = (vp_h - 42.0).max(220.0);
    let est_popup_h: f32 = if menu.show_priority_list { 564.0 } else { 398.0 };
    let popup_h = est_popup_h.min(max_popup_h);
    let (left, top) = clamp_popup_position(
        f32::from(menu.position.x),
        f32::from(menu.position.y),
        popup_w,
        popup_h,
        f32::from(vp.width),
        (vp_h - 28.0).max(240.0),
    );

    let pid = menu.pid;
    let is_suspended = menu.status == ProcessStatus::Suspended;
    let is_eco = menu.status == ProcessStatus::EfficiencyMode;
    let cur_prio = menu.current_priority;

    let item = |id: &'static str,
                label: String,
                danger: bool,
                enabled: bool,
                on_click: AppActionCallback| {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_2p5()
            .py_1p5()
            .rounded(px(5.0))
            .text_size(px(12.0))
            .text_color(if !enabled {
                p.text_muted.alpha(0.55)
            } else if danger {
                p.danger
            } else {
                p.text_primary
            })
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| {
                        if danger {
                            s.bg(p.danger_soft)
                        } else {
                            s.bg(p.row_hover_bg)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_click(this, cx);
                    }))
            })
            .child(label)
    };

    let n1 = menu.process_name.clone();
    let n2 = menu.process_name.clone();
    let n3 = menu.process_name.clone();
    let n4 = menu.process_name.clone();
    let n5 = menu.process_name.clone();
    let n6 = menu.process_name.clone();
    let path_open = menu.exe_path.clone();
    let path_copy = menu.exe_path.clone();

    Some(
        div()
            .id("context-menu-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("context-menu-card")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(popup_w))
                    .max_h(px(max_popup_h))
                    .overflow_y_scroll()
                    .p_1p5()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .rounded(p.radius_card)
                    .bg(p.menu_bg)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow(p.menu_shadow.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px_2p5()
                            .py_1p5()
                            .mb_1()
                            .border_b_1()
                            .border_color(p.divider)
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(menu.process_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(p.font_mono)
                                    .text_size(px(10.5))
                                    .text_color(p.accent)
                                    .child(format!("PID {pid}")),
                            ),
                    )
                    .child(item(
                        "ctx-kill",
                        "End Task".to_string(),
                        true,
                        true,
                        Box::new(move |this, cx| this.action_kill(pid, n1.clone(), cx)),
                    ))
                    .child(item(
                        "ctx-kill-tree",
                        "End Process Tree".to_string(),
                        true,
                        true,
                        Box::new(move |this, cx| this.action_kill_tree(pid, n2.clone(), cx)),
                    ))
                    .child(div().h(px(1.0)).my_1().bg(p.divider))
                    .child(item(
                        "ctx-suspend",
                        if is_suspended {
                            "Resume Process".to_string()
                        } else {
                            "Suspend Process".to_string()
                        },
                        false,
                        true,
                        Box::new(move |this, cx| {
                            this.action_toggle_suspend(pid, n3.clone(), is_suspended, cx);
                        }),
                    ))
                    .child(item(
                        "ctx-eco",
                        if is_eco {
                            "✓ Efficiency Mode (EcoQoS)".to_string()
                        } else {
                            "Enable Efficiency Mode (EcoQoS)".to_string()
                        },
                        false,
                        true,
                        Box::new(move |this, cx| {
                            this.action_toggle_eco(pid, n4.clone(), is_eco, cx);
                        }),
                    ))
                    .child(
                        // Priority expandable trigger
                        div()
                            .id("ctx-priority-toggle")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px_2p5()
                            .py_1p5()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(p.text_primary)
                            .hover(|s| s.bg(p.row_hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(m) = &mut this.context_menu {
                                    m.show_priority_list = !m.show_priority_list;
                                    cx.notify();
                                }
                            }))
                            .child(format!(
                                "Set Priority{}",
                                cur_prio
                                    .map(|pr| format!(" ({})", priority_label(pr)))
                                    .unwrap_or_default()
                            ))
                            .child(if menu.show_priority_list { "▾" } else { "▸" }),
                    )
                    .when(menu.show_priority_list, |el| {
                        el.child(
                            div()
                                .ml_2()
                                .pl_2()
                                .border_l_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .children(ALL_PRIORITIES.into_iter().map(|prio| {
                                    let is_cur = cur_prio == Some(prio);
                                    let pname = menu.process_name.clone();
                                    div()
                                        .id(("ctx-prio", prio as usize))
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(if is_cur {
                                            p.accent
                                        } else {
                                            p.text_secondary
                                        })
                                        .bg(if is_cur {
                                            p.accent_soft
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .hover(|s| {
                                            s.bg(p.row_hover_bg).text_color(p.text_primary)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.action_set_priority(pid, pname.clone(), prio, cx);
                                        }))
                                        .child(format!(
                                            "{}{}",
                                            if is_cur { "● " } else { "   " },
                                            priority_label(prio)
                                        ))
                                })),
                        )
                    })
                    .child(item(
                        "ctx-affinity",
                        "Set CPU Affinity…".to_string(),
                        false,
                        true,
                        Box::new(move |this, cx| this.open_affinity_modal(pid, n5.clone(), cx)),
                    ))
                    .child(div().h(px(1.0)).my_1().bg(p.divider))
                    .child(item(
                        "ctx-open-loc",
                        "Open File Location".to_string(),
                        false,
                        path_open.is_some(),
                        Box::new(move |this, cx| {
                            this.action_open_location(path_open.clone(), n6.clone(), cx);
                        }),
                    ))
                    .child(item(
                        "ctx-copy-pid",
                        format!("Copy PID ({pid})"),
                        false,
                        true,
                        Box::new(move |this, cx| {
                            this.context_menu = None;
                            cx.write_to_clipboard(ClipboardItem::new_string(pid.to_string()));
                            this.show_toast(format!("Copied PID {pid}"), false, cx);
                        }),
                    ))
                    .child(item(
                        "ctx-copy-path",
                        "Copy Executable Path".to_string(),
                        false,
                        path_copy.is_some(),
                        Box::new(move |this, cx| {
                            this.context_menu = None;
                            if let Some(ref ep) = path_copy {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    ep.display().to_string(),
                                ));
                                this.show_toast("Copied executable path", false, cx);
                            }
                        }),
                    )),
            ),
    )
}

/// Renders the interactive CPU Affinity editor dialog when open.
pub fn render_affinity_modal(
    app: &RustMgrApp,
    cx: &mut Context<RustMgrApp>,
) -> Option<impl IntoElement + use<>> {
    let modal = app.affinity_modal.as_ref()?.clone();
    let p = &app.palette;
    let total_bits = usize::BITS as usize;
    let available_cores: Vec<usize> = (0..total_bits)
        .filter(|&bit| (modal.system_mask & (1usize << bit)) != 0)
        .collect();
    let selected_count = modal.selected_mask.count_ones();
    let can_apply = modal.selected_mask != 0;

    Some(
        div()
            .id("affinity-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.48))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.affinity_modal = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("affinity-card")
                    .w(px(468.0))
                    .max_h(px(500.0))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .rounded(p.radius_card)
                    .bg(p.menu_bg)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow(p.menu_shadow.clone())
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child("Processor Affinity"),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(p.font_mono)
                                            .text_size(px(11.5))
                                            .text_color(p.text_muted)
                                            .child(format!(
                                                "{} (PID {}) · {selected_count}/{} cores",
                                                modal.process_name,
                                                modal.pid,
                                                available_cores.len()
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .id("aff-all")
                                            .px_2()
                                            .py_1()
                                            .rounded(p.radius_control)
                                            .bg(p.elevated_bg)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .cursor_pointer()
                                            .text_size(px(11.0))
                                            .text_color(p.text_primary)
                                            .hover(|s| s.bg(p.row_hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = &mut this.affinity_modal {
                                                    m.selected_mask = m.system_mask;
                                                    cx.notify();
                                                }
                                            }))
                                            .child("All CPUs"),
                                    )
                                    .child(
                                        div()
                                            .id("aff-clear")
                                            .px_2()
                                            .py_1()
                                            .rounded(p.radius_control)
                                            .bg(p.elevated_bg)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .cursor_pointer()
                                            .text_size(px(11.0))
                                            .text_color(p.text_secondary)
                                            .hover(|s| s.bg(p.row_hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = &mut this.affinity_modal {
                                                    m.selected_mask = 0;
                                                    cx.notify();
                                                }
                                            }))
                                            .child("Clear"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("aff-grid")
                            .max_h(px(280.0))
                            .overflow_y_scroll()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_1p5()
                            .children(available_cores.into_iter().map(|bit| {
                                let checked = (modal.selected_mask & (1usize << bit)) != 0;
                                div()
                                    .id(("aff-core", bit))
                                    .w(px(76.0))
                                    .py_1p5()
                                    .px_2()
                                    .rounded(p.radius_control)
                                    .bg(if checked { p.accent_soft } else { p.input_bg })
                                    .border_1()
                                    .border_color(if checked {
                                        p.accent_border
                                    } else {
                                        p.border_subtle
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .font_family(p.font_mono)
                                    .text_size(px(11.5))
                                    .text_color(if checked {
                                        p.accent
                                    } else {
                                        p.text_secondary
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(m) = &mut this.affinity_modal {
                                            m.selected_mask ^= 1usize << bit;
                                            cx.notify();
                                        }
                                    }))
                                    .child(format!("CPU {bit}"))
                                    .child(if checked { "✓" } else { "" })
                            })),
                    )
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(p.divider)
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("aff-cancel")
                                    .px_3()
                                    .py_1p5()
                                    .rounded(p.radius_control)
                                    .bg(p.elevated_bg)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .text_color(p.text_primary)
                                    .hover(|s| s.bg(p.row_hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.affinity_modal = None;
                                        cx.notify();
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("aff-apply")
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded(p.radius_control)
                                    .bg(if can_apply { p.accent } else { p.elevated_bg })
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if can_apply {
                                        p.text_on_accent
                                    } else {
                                        p.text_muted
                                    })
                                    .when(can_apply, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(p.accent_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.apply_affinity_modal(cx);
                                            }))
                                    })
                                    .child("Apply"),
                            ),
                    ),
            ),
    )
}
