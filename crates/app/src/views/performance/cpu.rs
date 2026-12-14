use std::sync::Arc;

use gpui::{Context, IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Sizable as _, h_flex, v_flex};
use sys_core::telemetry::DEFAULT_HISTORY_CAPACITY;

use crate::app::{CpuChartView, PerfResource, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, ChartValueFormatter, area_chart, sparkline};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_count, format_mhz, format_percent, format_percent_int, format_uptime};
use crate::i18n::tr;
use crate::theme::{ThemePalette, ThemeStyle, TypeScale};

use super::widgets::*;
use super::*;

pub(super) fn render_cpu_detail(
    app: &RustMgrApp,
    detail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let cpu = &app.snapshot.cpu;
    let cache = &app.perf_chart_cache;
    let s = tr(app.prefs.language);
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let t = app.chart_scroll_lag();
    let entity = cx.entity();
    let tab_idx = match app.cpu_chart_view {
        CpuChartView::Overall => 0,
        CpuChartView::PerCore => 1,
    };
    let window_lbl = history_window_label(
        DEFAULT_HISTORY_CAPACITY,
        app.prefs.poll_interval_ms,
        app.prefs.language,
    );
    let pct_fmt: ChartValueFormatter = Arc::new(format_percent);

    let live_speed = if cpu.current_speed_mhz > 0 {
        format_mhz(cpu.current_speed_mhz)
    } else {
        format_mhz(cpu.static_info.base_speed_mhz)
    };

    let cpu_title = v_flex()
        .flex_1()
        .gap_1()
        .min_w_0()
        .child(
            h_flex()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .text_size(TypeScale::display())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(s.perf_cpu),
                )
                .child(
                    div()
                        .font_features(tabular_font_features())
                        .text_size(TypeScale::display())
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(p.chart_cpu)
                        .child(format_percent(cpu.total_percent)),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .text_size(TypeScale::body())
                .text_color(p.text_muted)
                .child(ellipsis_text(cpu.static_info.model_name.clone())),
        );
    let cpu_copy_summary =
        format_performance_summary(&app.snapshot, &PerfResource::Cpu, app.prefs.language);
    let cpu_tabs = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .child(
            TabBar::new("cpu-view-mode")
                .segmented()
                .small()
                .selected_index(tab_idx)
                .child(Tab::new().label(s.perf_overall))
                .child(Tab::new().label(s.perf_logical_processors))
                .on_click(move |&idx, _, cx| {
                    let view = if idx == 0 {
                        CpuChartView::Overall
                    } else {
                        CpuChartView::PerCore
                    };
                    entity.update(cx, |this, cx| {
                        this.cpu_chart_view = view;
                        cx.notify();
                    });
                }),
        )
        .child(perf_copy_summary_button(
            "perf-copy-cpu",
            cpu_copy_summary,
            app.prefs.language,
            cx.entity(),
        ));
    let cpu_header = if detail_w >= 500.0 {
        h_flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(cpu_title)
            .child(cpu_tabs)
            .into_any_element()
    } else {
        v_flex()
            .gap_2()
            .child(cpu_title)
            .child(h_flex().child(cpu_tabs))
            .into_any_element()
    };

    v_flex()
        .gap_4()
        .child(cpu_header)
        .child(match app.cpu_chart_view {
            CpuChartView::Overall => v_flex()
                .gap_1()
                .child(chart_axis_header(s.perf_utilization, "100%", p))
                .child(div().h(px(240.0)).w_full().child(area_chart(ChartConfig {
                    primary: Arc::clone(&cache.cpu_total),
                    secondary: None,
                    capacity: DEFAULT_HISTORY_CAPACITY,
                    max_value: 100.0,
                    scroll_lag: t,
                    primary_color: p.chart_cpu,
                    secondary_color: p.chart_cpu_kernel,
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
                .child(chart_axis_footer(&window_lbl, "0%", p))
                .into_any_element(),
            CpuChartView::PerCore => {
                let cols = per_core_grid_cols(cpu.per_core_percent.len(), detail_w);
                div()
                    .grid()
                    .grid_cols(cols)
                    .gap_2()
                    .children(cpu.per_core_percent.iter().enumerate().map(|(i, &pct)| {
                        let series: Arc<[f32]> = cache
                            .cpu_per_core
                            .get(i)
                            .map(Arc::clone)
                            .unwrap_or_else(|| Arc::from([]));
                        v_flex()
                            .p_2()
                            .gap_1()
                            .rounded(p.radius_control)
                            .bg(p.surface_brush())
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .text_size(TypeScale::body_sm())
                                    .child(div().text_color(p.text_muted).child(format!("CPU {i}")))
                                    .child(
                                        div()
                                            .font_features(tabular_font_features())
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(format_percent_int(pct)),
                                    ),
                            )
                            .child(div().h(px(52.0)).w_full().child(sparkline(
                                series,
                                DEFAULT_HISTORY_CAPACITY,
                                100.0,
                                t,
                                p.chart_cpu,
                                p.chart_bg,
                                p.border_subtle,
                                px(4.0),
                            )))
                    }))
                    .into_any_element()
            }
        })
        .child(Divider::horizontal().color(p.divider))
        .child(
            div()
                .grid()
                .grid_cols(perf_metric_grid_cols(detail_w))
                .gap_x_6()
                .gap_y_4()
                .child(metric_readout(
                    s.perf_utilization,
                    format_percent(cpu.total_percent),
                    Some(p.chart_cpu),
                    p,
                ))
                .child(metric_readout(s.perf_speed, live_speed, None, p))
                .child(metric_readout(
                    s.perf_base_speed,
                    format_mhz(cpu.static_info.base_speed_mhz),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_user_time,
                    format_percent(cpu.user_percent),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_kernel_time,
                    format_percent(cpu.kernel_percent),
                    Some(p.chart_cpu_kernel),
                    p,
                ))
                .child(metric_readout(
                    s.perf_dpc_irq,
                    format!(
                        "{} / {}",
                        format_percent(cpu.dpc_percent),
                        format_percent(cpu.interrupt_percent)
                    ),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_cores_logical,
                    format!(
                        "{} / {}",
                        cpu.static_info.physical_cores, cpu.static_info.logical_processors
                    ),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.tab_processes,
                    format_count(u64::from(cpu.process_count)),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.col_threads,
                    format_count(u64::from(cpu.thread_count)),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.col_handles,
                    format_count(u64::from(cpu.handle_count)),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_uptime,
                    format_uptime(cpu.uptime_seconds),
                    None,
                    p,
                )),
        )
}
