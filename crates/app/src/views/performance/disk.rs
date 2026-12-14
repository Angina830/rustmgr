use std::sync::Arc;

use gpui::{Context, IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::progress::Progress;
use gpui_component::{h_flex, v_flex};
use sys_core::telemetry::{DEFAULT_HISTORY_CAPACITY, PhysicalDiskTelemetry};

use crate::app::{PerfResource, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, ChartValueFormatter, area_chart, auto_scale_max};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_bytes, format_nonneg_1dp, format_percent, format_rate};
use crate::i18n::{drive_type_label_i18n, tr};
use crate::theme::{ThemePalette, ThemeStyle, TypeScale};

use super::widgets::*;
use super::*;

pub(super) fn render_disk_detail(
    app: &RustMgrApp,
    disk_name: &str,
    detail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let disk = &app.snapshot.disk;
    let cache = &app.perf_chart_cache;
    let s = tr(app.prefs.language);
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let t = app.chart_scroll_lag();

    let selected: Option<&PhysicalDiskTelemetry> = if disk_name.is_empty() {
        disk.disks.first()
    } else {
        disk.disks
            .iter()
            .find(|d| d.name == disk_name)
            .or_else(|| disk.disks.first())
    };

    let (
        title,
        subtitle,
        active_pct,
        read_bps,
        write_bps,
        avg_ms,
        queue_len,
        active_series,
        read_series,
        write_series,
    ) = if let Some(d) = selected {
        let ds = cache.disks.get(&d.name);
        let act_s = ds
            .map(|s| Arc::clone(&s.active))
            .unwrap_or_else(|| Arc::from([d.active_percent]));
        let rd_s = ds
            .map(|s| Arc::clone(&s.read))
            .unwrap_or_else(|| Arc::from([d.read_bytes_per_sec as f32]));
        let wr_s = ds
            .map(|s| Arc::clone(&s.write))
            .unwrap_or_else(|| Arc::from([d.write_bytes_per_sec as f32]));
        let sub = match (d.model.is_empty(), d.media_type.is_empty()) {
            (false, false) => format!("{} · {}", d.model, d.media_type),
            (false, true) => d.model.clone(),
            (true, false) => d.media_type.clone(),
            (true, true) => String::new(),
        };
        (
            format_disk_title(&d.name, s.perf_disk),
            sub,
            d.active_percent,
            d.read_bytes_per_sec,
            d.write_bytes_per_sec,
            d.avg_response_ms,
            d.queue_length,
            act_s,
            rd_s,
            Some(wr_s),
        )
    } else {
        (
            s.perf_disk.to_string(),
            s.perf_no_disks.to_string(),
            disk.total_active_percent,
            disk.total_read_bytes_per_sec,
            disk.total_write_bytes_per_sec,
            0.0,
            0.0,
            Arc::clone(&cache.disk_active_percent),
            Arc::clone(&cache.disk_throughput),
            None,
        )
    };

    let tp_max = auto_scale_max(&read_series, write_series.as_deref(), 512.0 * 1024.0);
    let window_lbl = history_window_label(
        DEFAULT_HISTORY_CAPACITY,
        app.prefs.poll_interval_ms,
        app.prefs.language,
    );
    let pct_fmt: ChartValueFormatter = Arc::new(format_percent);
    let rate_fmt: ChartValueFormatter = Arc::new(|v| format_rate(v.max(0.0) as u64));

    // Match logical volumes belonging to this physical disk (only show all volumes as fallback
    // when there is a single physical disk; otherwise unlettered drives like Disk 0 should not
    // falsely display another drive's C:\ partition).
    let letters = selected
        .map(|d| disk_drive_letters(&d.name))
        .unwrap_or_default();
    let matching_volumes: Vec<_> = if letters.is_empty() {
        if disk.disks.len() <= 1 {
            disk.volumes.iter().collect()
        } else {
            Vec::new()
        }
    } else {
        disk.volumes
            .iter()
            .filter(|v| {
                v.root_path
                    .chars()
                    .next()
                    .is_some_and(|c| letters.contains(&c.to_ascii_uppercase()))
            })
            .collect()
    };

    let disk_title = v_flex()
        .flex_1()
        .gap_1()
        .min_w_0()
        .child(
            h_flex()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(TypeScale::display())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_features(tabular_font_features())
                        .text_size(TypeScale::display())
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(p.chart_disk)
                        .child(format_percent(active_pct)),
                ),
        )
        .when(!subtitle.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(TypeScale::body())
                    .text_color(p.text_muted)
                    .child(ellipsis_text(subtitle)),
            )
        });
    let disk_copy_summary = format_performance_summary(
        &app.snapshot,
        &PerfResource::Disk(disk_name.to_string()),
        app.prefs.language,
    );
    let disk_legend = h_flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .font_features(tabular_font_features())
        .text_size(TypeScale::body())
        .child(legend_dot(
            p.chart_disk,
            format!("{} {}", s.perf_read, format_rate(read_bps)),
            p,
        ))
        .child(legend_dot(
            p.chart_disk_secondary,
            format!("{} {}", s.perf_write, format_rate(write_bps)),
            p,
        ))
        .child(perf_copy_summary_button(
            "perf-copy-disk",
            disk_copy_summary,
            app.prefs.language,
            cx.entity(),
        ));
    let disk_header = if perf_detail_header_stacks(detail_w) {
        v_flex()
            .gap_2()
            .child(disk_title)
            .child(disk_legend)
            .into_any_element()
    } else {
        h_flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(disk_title)
            .child(disk_legend)
            .into_any_element()
    };

    v_flex()
        .gap_4()
        .child(disk_header)
        .child(
            div()
                .grid()
                .grid_cols(if detail_w >= 540.0 { 2 } else { 1 })
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .child(chart_axis_header(s.perf_active_time, "100%", p))
                        .child(div().h(px(196.0)).w_full().child(area_chart(ChartConfig {
                            primary: active_series,
                            secondary: None,
                            capacity: DEFAULT_HISTORY_CAPACITY,
                            max_value: 100.0,
                            scroll_lag: t,
                            primary_color: p.chart_disk,
                            secondary_color: p.chart_disk_secondary,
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
                        .child(chart_axis_footer(&window_lbl, "0%", p)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(chart_axis_header(
                            s.perf_transfer_rate,
                            &format_rate(tp_max as u64),
                            p,
                        ))
                        .child(div().h(px(196.0)).w_full().child(area_chart(ChartConfig {
                            primary: read_series,
                            secondary: write_series,
                            capacity: DEFAULT_HISTORY_CAPACITY,
                            max_value: tp_max,
                            scroll_lag: t,
                            primary_color: p.chart_disk,
                            secondary_color: p.chart_disk_secondary,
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
                            hover_format: Some((rate_fmt, app.prefs.poll_interval_ms, s.chart_now)),
                        })))
                        .child(chart_axis_footer(&window_lbl, "0 B/s", p)),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
        .child(
            div()
                .grid()
                .grid_cols(perf_metric_grid_cols(detail_w))
                .gap_x_6()
                .gap_y_4()
                .child(metric_readout(
                    s.perf_active_time,
                    format_percent(active_pct),
                    Some(p.chart_disk),
                    p,
                ))
                .child(metric_readout(s.perf_read, format_rate(read_bps), None, p))
                .child(metric_readout(
                    s.perf_write,
                    format_rate(write_bps),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_avg_response,
                    format!("{} ms", format_nonneg_1dp(f64::from(avg_ms))),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_queue_len,
                    format_nonneg_1dp(f64::from(queue_len)),
                    None,
                    p,
                )),
        )
        .when(!matching_volumes.is_empty(), |el| {
            el.child(Divider::horizontal().color(p.divider)).child(
                v_flex()
                    .gap_3()
                    .child(section_heading(s.perf_volumes, p))
                    .child(
                        div()
                            .grid()
                            .grid_cols(if detail_w >= 520.0 { 2 } else { 1 })
                            .gap_3()
                            .children(matching_volumes.into_iter().map(|v| {
                                let used = v.total_bytes.saturating_sub(v.free_bytes);
                                let pct = if v.total_bytes > 0 {
                                    ((used as f64 / v.total_bytes as f64) * 100.0) as f32
                                } else {
                                    0.0
                                };
                                let bar_color = if pct > 90.0 {
                                    p.danger
                                } else if pct > 75.0 {
                                    p.warning
                                } else {
                                    p.chart_disk
                                };
                                v_flex()
                                    .p_3()
                                    .gap_2()
                                    .rounded(p.radius_control)
                                    .bg(p.surface_brush())
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(TypeScale::body_lg())
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(p.text_primary)
                                                    .child(v.root_path.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(TypeScale::body_sm())
                                                    .text_color(p.text_muted)
                                                    .child(
                                                        drive_type_label_i18n(
                                                            &v.drive_type,
                                                            app.prefs.language,
                                                        )
                                                        .to_string(),
                                                    ),
                                            ),
                                    )
                                    .child(Progress::new().h(px(6.0)).bg(bar_color).value(pct))
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .font_features(tabular_font_features())
                                            .text_size(TypeScale::body_sm())
                                            .text_color(p.text_secondary)
                                            .child(format!(
                                                "{} / {}",
                                                format_bytes(used),
                                                format_bytes(v.total_bytes)
                                            ))
                                            .child(format!(
                                                "{} {}",
                                                format_bytes(v.free_bytes),
                                                s.perf_free.to_lowercase()
                                            )),
                                    )
                            })),
                    ),
            )
        })
}
