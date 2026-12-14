use std::sync::Arc;

use gpui::{Context, Hsla, IntoElement, div, prelude::*, px};
use gpui_component::scroll::Scrollbar;
use gpui_component::{h_flex, v_flex};
use sys_core::telemetry::DEFAULT_HISTORY_CAPACITY;

use crate::app::{PerfResource, RustMgrApp, ScrollTarget};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, area_chart, auto_scale_max, sparkline};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{
    format_bytes, format_mhz, format_network_bps, format_percent_int, format_rate,
};
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_rail_item(
    id: (&'static str, u64),
    resource: PerfResource,
    active: bool,
    title: String,
    headline: String,
    subtitle: String,
    series: Arc<[f32]>,
    secondary: Option<(Arc<[f32]>, Hsla)>,
    max_val: f32,
    t: f32,
    color: Hsla,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let tnum = tabular_font_features();
    let chart_el = match secondary {
        Some((sec, sec_color)) => area_chart(ChartConfig {
            primary: series,
            secondary: Some(sec),
            capacity: DEFAULT_HISTORY_CAPACITY,
            max_value: max_val,
            scroll_lag: t,
            primary_color: color,
            secondary_color: sec_color,
            grid_color: p.chart_grid,
            border_color: color.alpha(0.28),
            bg_color: p.chart_bg,
            crosshair_color: p.border_strong,
            tooltip_bg: p.popover_bg,
            tooltip_fg: p.text_primary,
            stroke_width: 1.4,
            show_grid: false,
            dashed_grid: false,
            smooth: false,
            radius: px(4.0),
            hover_format: None,
        })
        .into_any_element(),
        None => sparkline(
            series,
            DEFAULT_HISTORY_CAPACITY,
            max_val,
            t,
            color,
            p.chart_bg,
            color.alpha(0.28),
            px(4.0),
        )
        .into_any_element(),
    };

    h_flex()
        .id(id)
        .relative()
        .w_full()
        .h(px(60.0))
        .px_2()
        .gap_2()
        .items_center()
        .rounded(p.radius_control)
        .bg(if active {
            p.accent_soft
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if active {
            p.accent_border
        } else {
            gpui::transparent_black()
        })
        .cursor_pointer()
        .hover(|s| if active { s } else { s.bg(p.row_hover_bg) })
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.perf_resource != resource {
                this.perf_resource = resource.clone();
                this.reset_scroll_to_top(ScrollTarget::PerfDetail);
            }
            cx.notify();
        }))
        .when(active && p.use_left_nav_pill, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(2.0))
                    .top(px(14.0))
                    .bottom(px(14.0))
                    .w(px(3.0))
                    .rounded_full()
                    .bg(color),
            )
        })
        .child(
            div()
                .w(px(56.0))
                .h(px(36.0))
                .flex_shrink_0()
                .child(chart_el),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .items_baseline()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(TypeScale::body_lg())
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(p.text_primary)
                                .child(ellipsis_text(title)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_features(tnum.clone())
                                .text_size(TypeScale::body())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if active { color } else { p.text_secondary })
                                .child(headline),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .font_features(tnum)
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_muted)
                        .child(ellipsis_text(subtitle)),
                ),
        )
}

pub(super) fn render_resource_rail(
    app: &RustMgrApp,
    rail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let snap = &app.snapshot;
    let cache = &app.perf_chart_cache;
    let t = app.chart_scroll_lag();
    let s = tr(app.prefs.language);

    let speed_mhz = if snap.cpu.current_speed_mhz > 0 {
        snap.cpu.current_speed_mhz
    } else {
        snap.cpu.static_info.base_speed_mhz
    };
    let cpu_sub = if speed_mhz > 0 {
        format_mhz(speed_mhz)
    } else {
        format!(
            "{} {}",
            snap.cpu.static_info.logical_processors, s.perf_logical_cores_suffix
        )
    };
    let mem_sub = format!(
        "{} / {}",
        format_bytes(snap.memory.in_use_bytes),
        format_bytes(snap.memory.total_physical_bytes),
    );

    let mut list = v_flex().pl_2().pr_4().py_2().gap_1();

    // 1. CPU
    list = list.child(render_rail_item(
        ("rail-cpu", 0),
        PerfResource::Cpu,
        app.perf_resource == PerfResource::Cpu,
        s.perf_cpu.to_string(),
        format_percent_int(snap.cpu.total_percent),
        cpu_sub,
        Arc::clone(&cache.cpu_total),
        None,
        100.0,
        t,
        p.chart_cpu,
        p,
        cx,
    ));

    // 2. Memory
    list = list.child(render_rail_item(
        ("rail-mem", 0),
        PerfResource::Memory,
        app.perf_resource == PerfResource::Memory,
        s.perf_memory.to_string(),
        format_percent_int(snap.memory.usage_percent),
        mem_sub,
        Arc::clone(&cache.memory_percent),
        None,
        100.0,
        t,
        p.chart_memory,
        p,
        cx,
    ));

    // 3. Individual Physical Disks (or aggregate fallback if none)
    if snap.disk.disks.is_empty() {
        let disk_rw = snap
            .disk
            .total_read_bytes_per_sec
            .saturating_add(snap.disk.total_write_bytes_per_sec);
        let res = PerfResource::Disk(String::new());
        let active = matches!(app.perf_resource, PerfResource::Disk(_));
        list = list.child(render_rail_item(
            ("rail-disk", 0),
            res,
            active,
            s.perf_disk.to_string(),
            format_percent_int(snap.disk.total_active_percent),
            format_rate(disk_rw),
            Arc::clone(&cache.disk_active_percent),
            None,
            100.0,
            t,
            p.chart_disk,
            p,
            cx,
        ));
    } else {
        for (idx, d) in snap.disk.disks.iter().enumerate() {
            let res = PerfResource::Disk(d.name.clone());
            let active = app.perf_resource == res;
            let title = format_disk_title(&d.name, s.perf_disk);
            let rw = d.read_bytes_per_sec.saturating_add(d.write_bytes_per_sec);
            let sub = if !d.media_type.is_empty() {
                if rw > 0 {
                    format!("{} · {}", d.media_type, format_rate(rw))
                } else {
                    d.media_type.clone()
                }
            } else {
                format_rate(rw)
            };
            let series: Arc<[f32]> = cache
                .disks
                .get(&d.name)
                .map(|ds| Arc::clone(&ds.active))
                .unwrap_or_else(|| Arc::from([d.active_percent]));
            list = list.child(render_rail_item(
                ("rail-disk", idx as u64 + 1),
                res,
                active,
                title,
                format_percent_int(d.active_percent),
                sub,
                series,
                None,
                100.0,
                t,
                p.chart_disk,
                p,
                cx,
            ));
        }
    }

    // 4. Individual active/connected Network Adapters (matching Windows Task Manager:
    // hide disconnected adapters and Windows pseudo-tunnels like Teredo / Local Area Connection*).
    let rail_adapters: Vec<_> = {
        let active_real: Vec<_> = snap
            .network
            .interfaces
            .iter()
            .filter(|ad| {
                ad.is_up
                    && ad.link_speed_bps > 0
                    && !ad.alias.contains('*')
                    && !ad.description.to_ascii_lowercase().contains("teredo")
            })
            .collect();
        if active_real.is_empty() {
            snap.network
                .interfaces
                .iter()
                .filter(|ad| ad.is_up)
                .collect()
        } else {
            active_real
        }
    };

    if rail_adapters.is_empty() {
        let recv_f32 = Arc::clone(&cache.network_recv);
        let sent_f32 = Arc::clone(&cache.network_sent);
        let net_max = auto_scale_max(&recv_f32, Some(&sent_f32), 64.0 * 1024.0);
        let total = snap
            .network
            .total_recv_bytes_per_sec
            .saturating_add(snap.network.total_sent_bytes_per_sec);
        let sub = format!(
            "↓ {}  ↑ {}",
            format_network_bps(snap.network.total_recv_bytes_per_sec),
            format_network_bps(snap.network.total_sent_bytes_per_sec)
        );
        let res = PerfResource::Network(0);
        let active = matches!(app.perf_resource, PerfResource::Network(_));
        list = list.child(render_rail_item(
            ("rail-net", 0),
            res,
            active,
            s.perf_network.to_string(),
            format_network_bps(total),
            sub,
            recv_f32,
            Some((sent_f32, p.chart_network_tx)),
            net_max,
            t,
            p.chart_network_rx,
            p,
            cx,
        ));
    } else {
        for ad in rail_adapters {
            let res = PerfResource::Network(ad.interface_luid);
            let active = app.perf_resource == res;
            let title = if ad.alias.is_empty() {
                ad.description.clone()
            } else {
                ad.alias.clone()
            };
            let total = ad.recv_bytes_per_sec.saturating_add(ad.sent_bytes_per_sec);
            let sub = format!(
                "↓ {}  ↑ {}",
                format_network_bps(ad.recv_bytes_per_sec),
                format_network_bps(ad.sent_bytes_per_sec)
            );
            let (recv_f32, sent_f32): (Arc<[f32]>, Arc<[f32]>) = cache
                .networks
                .get(&ad.interface_luid)
                .map(|ns| (Arc::clone(&ns.recv), Arc::clone(&ns.sent)))
                .unwrap_or_else(|| {
                    (
                        Arc::from([ad.recv_bytes_per_sec as f32]),
                        Arc::from([ad.sent_bytes_per_sec as f32]),
                    )
                });
            let max_val = auto_scale_max(&recv_f32, Some(&sent_f32), 64.0 * 1024.0);
            list = list.child(render_rail_item(
                ("rail-net", ad.interface_luid),
                res,
                active,
                title,
                format_network_bps(total),
                sub,
                recv_f32,
                Some((sent_f32, p.chart_network_tx)),
                max_val,
                t,
                p.chart_network_rx,
                p,
                cx,
            ));
        }
    }

    // 5. Individual GPUs (or fallback)
    if snap.gpu.adapters.is_empty() {
        let res = PerfResource::Gpu(0);
        let active = matches!(app.perf_resource, PerfResource::Gpu(_));
        list = list.child(render_rail_item(
            ("rail-gpu", 0),
            res,
            active,
            s.perf_gpu.to_string(),
            format_percent_int(snap.gpu.overall_percent),
            s.perf_no_adapter.to_string(),
            Arc::clone(&cache.gpu_percent),
            None,
            100.0,
            t,
            p.chart_gpu,
            p,
            cx,
        ));
    } else {
        for (idx, ad) in snap.gpu.adapters.iter().enumerate() {
            let res = PerfResource::Gpu(idx);
            let active = app.perf_resource == res;
            let title = format!("{} {idx}", s.perf_gpu);
            let series = cache
                .gpus
                .get(&(ad.luid_high, ad.luid_low))
                .map(Arc::clone)
                .unwrap_or_else(|| Arc::clone(&cache.gpu_percent));
            list = list.child(render_rail_item(
                ("rail-gpu", idx as u64 + 1),
                res,
                active,
                title,
                format_percent_int(ad.overall_percent),
                ad.name.clone(),
                series,
                None,
                100.0,
                t,
                p.chart_gpu,
                p,
                cx,
            ));
        }
    }

    div()
        .relative()
        .w(px(rail_w))
        .flex_shrink_0()
        .h_full()
        .bg(p.sidebar_bg.alpha(0.65))
        .border_r_1()
        .border_color(p.border_subtle)
        .overflow_hidden()
        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
            this.handle_smooth_wheel(ScrollTarget::PerfRail, ev, window, cx);
        }))
        .child(
            div()
                .id("perf-resource-rail")
                .size_full()
                .overflow_y_scroll()
                .map(|mut el| {
                    el.style().restrict_scroll_to_axis = Some(true);
                    el
                })
                .track_scroll(&app.perf_rail_scroll_handle)
                .child(list),
        )
        .child(Scrollbar::vertical(&app.perf_rail_scroll_handle))
}
