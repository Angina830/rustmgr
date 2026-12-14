use std::sync::Arc;

use gpui::{Context, IntoElement, div, prelude::*, px, relative};
use gpui_component::divider::Divider;
use gpui_component::{h_flex, v_flex};
use sys_core::telemetry::DEFAULT_HISTORY_CAPACITY;

use crate::app::{PerfResource, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, ChartValueFormatter, area_chart};
use crate::format::{format_bytes, format_percent};
use crate::i18n::tr;
use crate::theme::{ThemePalette, ThemeStyle, TypeScale};

use super::widgets::*;
use super::*;

pub(super) fn render_memory_detail(
    app: &RustMgrApp,
    detail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let mem = &app.snapshot.memory;
    let cache = &app.perf_chart_cache;
    let s = tr(app.prefs.language);
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let t = app.chart_scroll_lag();

    let total = mem.total_physical_bytes.max(1) as f32;
    let in_use_frac = (mem.in_use_bytes as f32 / total).clamp(0.0, 1.0);
    let cached_clamped = mem.cached_bytes.min(mem.available_bytes);
    let free_bytes = mem.available_bytes.saturating_sub(cached_clamped);
    let cached_frac = (cached_clamped as f32 / total).clamp(0.0, 1.0 - in_use_frac);
    let free_frac = (1.0 - in_use_frac - cached_frac).max(0.0);
    let window_lbl = history_window_label(
        DEFAULT_HISTORY_CAPACITY,
        app.prefs.poll_interval_ms,
        app.prefs.language,
    );
    let pct_fmt: ChartValueFormatter = Arc::new(format_percent);

    let mem_title = h_flex()
        .items_baseline()
        .gap_3()
        .child(
            div()
                .whitespace_nowrap()
                .text_size(TypeScale::display())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(s.perf_memory),
        )
        .child(
            div()
                .whitespace_nowrap()
                .font_features(tabular_font_features())
                .text_size(TypeScale::display())
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(p.chart_memory)
                .child(format_percent(mem.usage_percent)),
        );
    let mem_ratio = div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_features(tabular_font_features())
        .text_size(TypeScale::body_lg())
        .text_color(p.text_secondary)
        .child(format!(
            "{} / {}",
            format_bytes(mem.in_use_bytes),
            format_bytes(mem.total_physical_bytes)
        ));
    let mem_copy_summary =
        format_performance_summary(&app.snapshot, &PerfResource::Memory, app.prefs.language);
    let mem_right = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .child(mem_ratio)
        .child(perf_copy_summary_button(
            "perf-copy-mem",
            mem_copy_summary,
            app.prefs.language,
            cx.entity(),
        ));
    let mem_header = if detail_w >= 460.0 {
        h_flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(mem_title)
            .child(mem_right)
            .into_any_element()
    } else {
        v_flex()
            .gap_1()
            .child(mem_title)
            .child(mem_right)
            .into_any_element()
    };

    v_flex()
        .gap_4()
        .child(mem_header)
        .child(
            v_flex()
                .gap_1()
                .child(chart_axis_header(
                    s.perf_memory_usage,
                    &format_bytes(mem.total_physical_bytes),
                    p,
                ))
                .child(div().h(px(220.0)).w_full().child(area_chart(ChartConfig {
                    primary: Arc::clone(&cache.memory_percent),
                    secondary: None,
                    capacity: DEFAULT_HISTORY_CAPACITY,
                    max_value: 100.0,
                    scroll_lag: t,
                    primary_color: p.chart_memory,
                    secondary_color: p.chart_memory,
                    grid_color: p.chart_grid,
                    border_color: p.border_subtle,
                    bg_color: p.chart_bg,
                    crosshair_color: p.border_strong,
                    tooltip_bg: p.popover_bg,
                    tooltip_fg: p.text_primary,
                    stroke_width: 2.0,
                    show_grid: true,
                    dashed_grid,
                    smooth: true,
                    radius: p.radius_control,
                    hover_format: Some((pct_fmt, app.prefs.poll_interval_ms, s.chart_now)),
                })))
                .child(chart_axis_footer(&window_lbl, "0", p)),
        )
        .child(
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_x_3()
                        .gap_y_1()
                        .child(
                            div()
                                .text_size(TypeScale::body())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_secondary)
                                .child(s.perf_composition),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_x_4()
                                .gap_y_1()
                                .text_size(TypeScale::body_sm())
                                .font_features(tabular_font_features())
                                .child(legend_dot(
                                    p.chart_memory,
                                    format!("{} {}", s.perf_in_use, format_bytes(mem.in_use_bytes)),
                                    p,
                                ))
                                .child(legend_dot(
                                    p.chart_memory.alpha(0.42),
                                    format!("{} {}", s.perf_cached, format_bytes(cached_clamped)),
                                    p,
                                ))
                                .child(legend_dot(
                                    p.border_strong,
                                    format!("{} {}", s.perf_free, format_bytes(free_bytes)),
                                    p,
                                )),
                        ),
                )
                .child(
                    h_flex()
                        .h(px(10.0))
                        .w_full()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(p.divider)
                        .child(div().h_full().w(relative(in_use_frac)).bg(p.chart_memory))
                        .child(
                            div()
                                .h_full()
                                .w(relative(cached_frac))
                                .bg(p.chart_memory.alpha(0.38)),
                        )
                        .child(
                            div()
                                .h_full()
                                .w(relative(free_frac))
                                .bg(gpui::transparent_black()),
                        ),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
        // Spacious responsive grid so `Committed: 26.66 GB / 41.66 GB` never truncates!
        .child(
            div()
                .grid()
                .grid_cols(perf_metric_grid_cols(detail_w))
                .gap_x_6()
                .gap_y_4()
                .child(metric_readout(
                    s.perf_in_use,
                    format_bytes(mem.in_use_bytes),
                    Some(p.chart_memory),
                    p,
                ))
                .child(metric_readout(
                    s.perf_available,
                    format_bytes(mem.available_bytes),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_committed,
                    format!(
                        "{} / {}",
                        format_bytes(mem.commit_used_bytes),
                        format_bytes(mem.commit_limit_bytes)
                    ),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_cached,
                    format_bytes(mem.cached_bytes),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_paged_pool,
                    format_bytes(mem.paged_pool_bytes),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_non_paged_pool,
                    format_bytes(mem.non_paged_pool_bytes),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_total_physical,
                    format_bytes(mem.total_physical_bytes),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_page_size,
                    format_bytes(mem.page_size_bytes),
                    None,
                    p,
                )),
        )
}
