use std::sync::Arc;

use gpui::{Context, IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::{h_flex, v_flex};
use sys_core::telemetry::DEFAULT_HISTORY_CAPACITY;

use crate::app::{PerfResource, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, ChartValueFormatter, area_chart, auto_scale_max};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_bytes, format_link_speed, format_network_bps};
use crate::i18n::tr;
use crate::theme::{ThemePalette, ThemeStyle, TypeScale};

use super::widgets::*;
use super::*;

pub(super) fn render_network_detail(
    app: &RustMgrApp,
    luid: u64,
    detail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let net = &app.snapshot.network;
    let cache = &app.perf_chart_cache;
    let s = tr(app.prefs.language);
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let t = app.chart_scroll_lag();

    let selected = if luid == 0 {
        net.interfaces.first()
    } else {
        net.interfaces
            .iter()
            .find(|a| a.interface_luid == luid)
            .or_else(|| net.interfaces.first())
    };

    let (
        title,
        description,
        recv_bps,
        sent_bps,
        total_recv,
        total_sent,
        link_speed,
        is_up,
        recv,
        sent,
    ) = if let Some(ad) = selected {
        let ns = cache.networks.get(&ad.interface_luid);
        let r_s = ns
            .map(|s| Arc::clone(&s.recv))
            .unwrap_or_else(|| Arc::from([ad.recv_bytes_per_sec as f32]));
        let s_s = ns
            .map(|s| Arc::clone(&s.sent))
            .unwrap_or_else(|| Arc::from([ad.sent_bytes_per_sec as f32]));
        let name = if ad.alias.is_empty() {
            ad.description.clone()
        } else {
            ad.alias.clone()
        };
        (
            name,
            ad.description.clone(),
            ad.recv_bytes_per_sec,
            ad.sent_bytes_per_sec,
            ad.total_recv_bytes,
            ad.total_sent_bytes,
            ad.link_speed_bps,
            ad.is_up,
            r_s,
            s_s,
        )
    } else {
        (
            s.perf_network.to_string(),
            s.perf_no_adapter.to_string(),
            net.total_recv_bytes_per_sec,
            net.total_sent_bytes_per_sec,
            0,
            0,
            0,
            false,
            Arc::clone(&cache.network_recv),
            Arc::clone(&cache.network_sent),
        )
    };

    let max_val = auto_scale_max(&recv, Some(&sent), 64.0 * 1024.0);
    let window_lbl = history_window_label(
        DEFAULT_HISTORY_CAPACITY,
        app.prefs.poll_interval_ms,
        app.prefs.language,
    );
    let net_fmt: ChartValueFormatter = Arc::new(|v| format_network_bps(v.max(0.0) as u64));

    let net_title = v_flex()
        .flex_1()
        .gap_1()
        .min_w_0()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(if is_up { p.success } else { p.text_muted }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(TypeScale::display())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(ellipsis_text(title)),
                ),
        )
        .when(!description.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(TypeScale::body())
                    .text_color(p.text_muted)
                    .child(ellipsis_text(description)),
            )
        });
    let net_copy_summary = format_performance_summary(
        &app.snapshot,
        &PerfResource::Network(luid),
        app.prefs.language,
    );
    let net_legend = h_flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .font_features(tabular_font_features())
        .text_size(TypeScale::body())
        .child(legend_dot(
            p.chart_network_rx,
            format!("{} {}", s.perf_receive, format_network_bps(recv_bps)),
            p,
        ))
        .child(legend_dot(
            p.chart_network_tx,
            format!("{} {}", s.perf_send, format_network_bps(sent_bps)),
            p,
        ))
        .child(perf_copy_summary_button(
            "perf-copy-net",
            net_copy_summary,
            app.prefs.language,
            cx.entity(),
        ));
    let net_header = if perf_detail_header_stacks(detail_w) {
        v_flex()
            .gap_2()
            .child(net_title)
            .child(net_legend)
            .into_any_element()
    } else {
        h_flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(net_title)
            .child(net_legend)
            .into_any_element()
    };

    v_flex()
        .gap_4()
        .child(net_header)
        .child(
            v_flex()
                .gap_1()
                .child(chart_axis_header(
                    s.perf_throughput,
                    &format_network_bps(max_val as u64),
                    p,
                ))
                .child(div().h(px(230.0)).w_full().child(area_chart(ChartConfig {
                    primary: recv,
                    secondary: Some(sent),
                    capacity: DEFAULT_HISTORY_CAPACITY,
                    max_value: max_val,
                    scroll_lag: t,
                    primary_color: p.chart_network_rx,
                    secondary_color: p.chart_network_tx,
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
                    hover_format: Some((net_fmt, app.prefs.poll_interval_ms, s.chart_now)),
                })))
                .child(chart_axis_footer(&window_lbl, "0 Kbps", p)),
        )
        .child(Divider::horizontal().color(p.divider))
        .child(
            div()
                .grid()
                .grid_cols(perf_metric_grid_cols(detail_w))
                .gap_x_6()
                .gap_y_4()
                .child(metric_readout(
                    s.perf_receive,
                    format_network_bps(recv_bps),
                    Some(p.chart_network_rx),
                    p,
                ))
                .child(metric_readout(
                    s.perf_send,
                    format_network_bps(sent_bps),
                    Some(p.chart_network_tx),
                    p,
                ))
                .child(metric_readout(
                    s.perf_link_speed,
                    format_link_speed(link_speed),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_total_received,
                    format_bytes(total_recv),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_total_sent,
                    format_bytes(total_sent),
                    None,
                    p,
                ))
                .child(metric_readout(
                    s.perf_adapter_status,
                    if is_up {
                        s.perf_connected.to_string()
                    } else {
                        s.perf_disconnected.to_string()
                    },
                    Some(if is_up { p.success } else { p.text_muted }),
                    p,
                )),
        )
}
