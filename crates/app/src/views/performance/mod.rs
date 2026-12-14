//! Performance telemetry dashboard: balanced 2-pane master-detail split with per-device
//! left resource rail (CPU, Memory, each physical Disk, each Network adapter, each GPU —
//! matching Windows Task Manager) and spacious telemetry canvas with continuous smooth
//! horizontal scrolling charts and instant zero-lag hover crosshairs.

mod cpu;
mod disk;
mod gpu;
mod memory;
mod network;
mod rail;
mod split;
mod summary;
#[cfg(test)]
mod tests;
mod widgets;

use cpu::render_cpu_detail;
use disk::render_disk_detail;
use gpu::render_gpu_detail;
use memory::render_memory_detail;
use network::render_network_detail;
use rail::render_resource_rail;
#[allow(unused_imports)]
pub use split::{
    SPLIT_DEFAULT_EXPAND_W, SPLIT_LEFT_MIN_W, SPLIT_PANE_MAX_W, SPLIT_PANE_MIN_W, SPLIT_SASH_W,
    SPLIT_VIEW_MIN_VIEWPORT_W, render_performance_split_pane, split_pane_widths,
    split_pane_widths_with_custom, split_view_expand_target_width, split_view_fits,
};
pub(crate) use summary::format_performance_summary;

use std::time::Duration;

use gpui::{Animation, AnimationExt as _, Context, IntoElement, Window, div, prelude::*, px};
use gpui_component::animation::cubic_bezier;
use gpui_component::h_flex;
use gpui_component::scroll::Scrollbar;

use crate::app::{PerfResource, RustMgrApp, ScrollTarget};
use crate::i18n::{Language, tr};

/// Computes the localized rolling chart window label from visible slots and polling interval.
pub(super) fn history_window_label(
    visible_slots: usize,
    poll_interval_ms: u64,
    lang: Language,
) -> String {
    let s = tr(lang);
    let secs = ((visible_slots as u64).saturating_mul(poll_interval_ms.max(50)) / 1000).max(1);
    if secs == 1 {
        format!("1 {}", s.chart_second)
    } else {
        format!("{secs} {}", s.chart_seconds)
    }
}

/// Formats a Windows PDH physical disk instance name (e.g. `"0"`, `"1 C:"`, `"2 D: E:"`)
/// into a clean localized title (e.g. `"Disk 1 (C:)"` / `"Диск 1 (C:)"`).
pub(super) fn format_disk_title(disk_name: &str, prefix: &str) -> String {
    let mut parts = disk_name.split_whitespace();
    let Some(index) = parts.next() else {
        return prefix.to_string();
    };
    let letters: Vec<&str> = parts.collect();
    if letters.is_empty() {
        format!("{prefix} {index}")
    } else {
        format!("{prefix} {index} ({})", letters.join(" "))
    }
}

/// Extracts uppercase drive letters (e.g. `['C', 'D']`) from a PDH physical disk name like `"1 C: D:"`.
pub(super) fn disk_drive_letters(disk_name: &str) -> Vec<char> {
    disk_name
        .split_whitespace()
        .skip(1)
        .filter_map(|tok| {
            let trimmed = tok.trim_end_matches(':');
            if trimmed.len() == 1 {
                trimmed.chars().next().map(|c| c.to_ascii_uppercase())
            } else {
                None
            }
        })
        .collect()
}

pub(super) const PERF_RAIL_WIDTH_WIDE: f32 = 252.0;
pub(super) const PERF_RAIL_WIDTH_COMPACT: f32 = 204.0;
pub(super) const PERF_DETAIL_HPAD: f32 = 48.0; // pl_6 (24px) + pr_6 (24px)

/// Responsive width for the left Performance resource rail so 1080p @ 200% DPI (`960×540`)
/// reclaims extra horizontal room for charts and grids while desktop widths keep full 252px.
#[must_use]
pub(super) fn perf_rail_width(viewport_w: f32, sidebar_w: f32) -> f32 {
    let content_w = (viewport_w - sidebar_w).max(320.0);
    if content_w < 780.0 {
        PERF_RAIL_WIDTH_COMPACT
    } else {
        PERF_RAIL_WIDTH_WIDE
    }
}

/// Responsive column count for the 5 GPU engine meters so Russian & English labels
/// (`Копирование`, `Декод видео`, `Кодир. видео`, `Вычисления`) never truncate to 4-letter stubs.
#[must_use]
pub(super) fn gpu_engine_grid_cols(detail_width: f32) -> u16 {
    if detail_width >= 760.0 {
        5
    } else if detail_width >= 450.0 {
        3
    } else {
        2
    }
}

/// Responsive column count for Dedicated / Shared GPU VRAM meters so
/// `Выделенная память ГП 1.61 GB / 7.96 GB` never collides with `Общая память ГП`.
#[must_use]
pub(super) fn gpu_vram_grid_cols(detail_width: f32) -> u16 {
    if detail_width >= 660.0 { 2 } else { 1 }
}

/// Responsive column count for Performance metric readouts (3 cols normally, 2 on narrow panes).
#[must_use]
pub(super) fn perf_metric_grid_cols(detail_width: f32) -> u16 {
    if detail_width >= 500.0 { 3 } else { 2 }
}

/// Whether Disk / Network detail headers (title + two rate legend items) should stack vertically
/// so Russian & English read/write or receive/send rates never overlap the resource heading.
#[must_use]
pub(super) fn perf_detail_header_stacks(detail_width: f32) -> bool {
    detail_width < 560.0
}

/// Responsive column count for `Performance -> CPU -> Logical Processors` tiles so `CPU 15 100%`
/// never crowds on narrow panes (e.g. 900px window with expanded sidebar -> `detail_w ~368px`).
#[must_use]
pub(super) fn per_core_grid_cols(core_count: usize, detail_width: f32) -> u16 {
    let desired: u16 = if core_count <= 4 {
        2
    } else if core_count <= 16 {
        4
    } else {
        6
    };
    let max_fit = ((detail_width / 120.0).floor() as u16).max(2);
    desired.min(max_fit)
}

/// Renders the Performance master-detail dashboard.
pub fn render_performance_view(
    app: &RustMgrApp,
    window: &Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = &app.palette;
    let resource = app.perf_resource.clone();
    let res_key = resource.anim_key();
    let viewport_w = f32::from(window.viewport_size().width);
    let sidebar_w = app.animated_sidebar_width();
    let rail_w = perf_rail_width(viewport_w, sidebar_w);
    let detail_w = (viewport_w - sidebar_w - rail_w - PERF_DETAIL_HPAD).max(240.0);

    h_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_resource_rail(app, rail_w, p, cx))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::PerfDetail, ev, window, cx);
                }))
                .child(
                    div()
                        .id(("perf-detail-scroll", res_key))
                        .size_full()
                        .overflow_y_scroll()
                        .map(|mut el| {
                            el.style().restrict_scroll_to_axis = Some(true);
                            el
                        })
                        .track_scroll(&app.perf_detail_scroll_handle)
                        .child(
                            div()
                                .w_full()
                                .pl_6()
                                .pr_6()
                                .py_4()
                                .child(match &resource {
                                    PerfResource::Cpu => {
                                        render_cpu_detail(app, detail_w, p, cx).into_any_element()
                                    }
                                    PerfResource::Memory => {
                                        render_memory_detail(app, detail_w, p, cx)
                                            .into_any_element()
                                    }
                                    PerfResource::Disk(name) => {
                                        render_disk_detail(app, name, detail_w, p, cx)
                                            .into_any_element()
                                    }
                                    PerfResource::Network(luid) => {
                                        render_network_detail(app, *luid, detail_w, p, cx)
                                            .into_any_element()
                                    }
                                    PerfResource::Gpu(idx) => {
                                        render_gpu_detail(app, *idx, detail_w, p, cx)
                                            .into_any_element()
                                    }
                                })
                                .with_animation(
                                    ("perf-pane-enter", res_key),
                                    Animation::new(Duration::from_millis(160))
                                        .with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                                    |el, delta| {
                                        el.opacity(0.65 + 0.35 * delta).mt(px((1.0 - delta) * 5.0))
                                    },
                                ),
                        ),
                )
                .child(Scrollbar::vertical(&app.perf_detail_scroll_handle)),
        )
}
