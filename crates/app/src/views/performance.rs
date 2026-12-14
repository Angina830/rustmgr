//! Performance telemetry dashboard: balanced 2-pane master-detail split with per-device
//! left resource rail (CPU, Memory, each physical Disk, each Network adapter, each GPU —
//! matching Windows Task Manager) and spacious telemetry canvas with continuous smooth
//! horizontal scrolling charts and instant zero-lag hover crosshairs.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, ClipboardItem, Context, Entity, Hsla, IntoElement, Window, div,
    prelude::*, px, relative,
};
use gpui_component::animation::cubic_bezier;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::divider::Divider;
use gpui_component::progress::Progress;
use gpui_component::scroll::Scrollbar;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::snapshot::SystemSnapshot;
use sys_core::telemetry::{DEFAULT_HISTORY_CAPACITY, PhysicalDiskTelemetry};

use crate::app::{CpuChartView, PerfResource, RustMgrApp, ScrollTarget};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{
    ChartConfig, ChartValueFormatter, area_chart, auto_scale_max, sparkline,
};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{
    format_bytes, format_count, format_link_speed, format_mhz, format_network_bps,
    format_nonneg_1dp, format_percent, format_percent_int, format_rate, format_uptime,
};
use crate::i18n::{Language, drive_type_label_i18n, tr};
use crate::theme::{ThemePalette, ThemeStyle};

/// Computes the localized rolling chart window label from visible slots and polling interval.
fn history_window_label(visible_slots: usize, poll_interval_ms: u64, lang: Language) -> String {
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
fn format_disk_title(disk_name: &str, prefix: &str) -> String {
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
fn disk_drive_letters(disk_name: &str) -> Vec<char> {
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

const PERF_RAIL_WIDTH_WIDE: f32 = 252.0;
const PERF_RAIL_WIDTH_COMPACT: f32 = 204.0;
const PERF_DETAIL_HPAD: f32 = 52.0; // pl_6 (24px) + pr(28px)

/// Responsive width for the left Performance resource rail so 1080p @ 200% DPI (`960×540`)
/// reclaims extra horizontal room for charts and grids while desktop widths keep full 252px.
#[must_use]
fn perf_rail_width(viewport_w: f32, sidebar_w: f32) -> f32 {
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
fn gpu_engine_grid_cols(detail_width: f32) -> u16 {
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
fn gpu_vram_grid_cols(detail_width: f32) -> u16 {
    if detail_width >= 660.0 { 2 } else { 1 }
}

/// Responsive column count for Performance metric readouts (3 cols normally, 2 on narrow panes).
#[must_use]
fn perf_metric_grid_cols(detail_width: f32) -> u16 {
    if detail_width >= 500.0 { 3 } else { 2 }
}

/// Whether Disk / Network detail headers (title + two rate legend items) should stack vertically
/// so Russian & English read/write or receive/send rates never overlap the resource heading.
#[must_use]
fn perf_detail_header_stacks(detail_width: f32) -> bool {
    detail_width < 560.0
}

/// Responsive column count for `Performance -> CPU -> Logical Processors` tiles so `CPU 15 100%`
/// never crowds on narrow panes (e.g. 900px window with expanded sidebar -> `detail_w ~368px`).
#[must_use]
fn per_core_grid_cols(core_count: usize, detail_width: f32) -> u16 {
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
                                .pr(px(28.0))
                                .py_5()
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

#[allow(clippy::too_many_arguments)]
fn render_rail_item(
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
        .px_2p5()
        .gap_2p5()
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
                .gap(px(2.0))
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
                                .text_size(px(12.5))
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
                                .text_size(px(12.0))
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
                        .text_size(px(11.0))
                        .text_color(p.text_muted)
                        .child(ellipsis_text(subtitle)),
                ),
        )
}

fn render_resource_rail(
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

    let mut list = v_flex().pl_2p5().pr(px(16.0)).py_2p5().gap_1();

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

fn render_cpu_detail(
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
        .gap(px(2.0))
        .min_w_0()
        .child(
            h_flex()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(s.perf_cpu),
                )
                .child(
                    div()
                        .font_features(tabular_font_features())
                        .text_size(px(20.0))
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
                .text_size(px(12.5))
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
            .gap_2p5()
            .child(cpu_title)
            .child(h_flex().child(cpu_tabs))
            .into_any_element()
    };

    v_flex()
        .gap_5()
        .child(cpu_header)
        .child(match app.cpu_chart_view {
            CpuChartView::Overall => v_flex()
                .gap_1p5()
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
                    .gap_2p5()
                    .children(cpu.per_core_percent.iter().enumerate().map(|(i, &pct)| {
                        let series: Arc<[f32]> = cache
                            .cpu_per_core
                            .get(i)
                            .map(Arc::clone)
                            .unwrap_or_else(|| Arc::from([]));
                        v_flex()
                            .p_2p5()
                            .gap_1p5()
                            .rounded(p.radius_control)
                            .bg(p.surface_brush())
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .text_size(px(11.5))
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

fn render_memory_detail(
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
                .text_size(px(20.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(s.perf_memory),
        )
        .child(
            div()
                .whitespace_nowrap()
                .font_features(tabular_font_features())
                .text_size(px(20.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(p.chart_memory)
                .child(format_percent(mem.usage_percent)),
        );
    let mem_ratio = div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_features(tabular_font_features())
        .text_size(px(13.0))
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
            .gap_1p5()
            .child(mem_title)
            .child(mem_right)
            .into_any_element()
    };

    v_flex()
        .gap_5()
        .child(mem_header)
        .child(
            v_flex()
                .gap_1p5()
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
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_secondary)
                                .child(s.perf_composition),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_x_4()
                                .gap_y_1()
                                .text_size(px(11.5))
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

fn render_disk_detail(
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
        .gap(px(2.0))
        .min_w_0()
        .child(
            h_flex()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(px(20.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_features(tabular_font_features())
                        .text_size(px(20.0))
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
                    .text_size(px(12.5))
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
        .text_size(px(12.5))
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
        .gap_5()
        .child(disk_header)
        .child(
            div()
                .grid()
                .grid_cols(if detail_w >= 540.0 { 2 } else { 1 })
                .gap_4()
                .child(
                    v_flex()
                        .gap_1p5()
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
                        .gap_1p5()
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
                                                    .text_size(px(13.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(p.text_primary)
                                                    .child(v.root_path.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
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
                                            .text_size(px(11.5))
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

fn render_network_detail(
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
        .gap(px(2.0))
        .min_w_0()
        .child(
            h_flex()
                .items_center()
                .gap_2p5()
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
                        .text_size(px(20.0))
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
                    .text_size(px(12.5))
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
        .text_size(px(12.5))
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
        .gap_5()
        .child(net_header)
        .child(
            v_flex()
                .gap_1p5()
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

fn render_gpu_detail(
    app: &RustMgrApp,
    gpu_idx: usize,
    detail_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let gpu = &app.snapshot.gpu;
    let cache = &app.perf_chart_cache;
    let s = tr(app.prefs.language);
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let t = app.chart_scroll_lag();
    let window_lbl = history_window_label(
        DEFAULT_HISTORY_CAPACITY,
        app.prefs.poll_interval_ms,
        app.prefs.language,
    );
    let pct_fmt: ChartValueFormatter = Arc::new(format_percent);

    let selected = gpu.adapters.get(gpu_idx).or_else(|| gpu.adapters.first());
    let (heading, model_name, pct, series) = if let Some(ad) = selected {
        let ser = cache
            .gpus
            .get(&(ad.luid_high, ad.luid_low))
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&cache.gpu_percent));
        (
            format!("{} {gpu_idx}", s.perf_gpu),
            ad.name.clone(),
            ad.overall_percent,
            ser,
        )
    } else {
        (
            s.perf_gpu.to_string(),
            s.perf_no_adapter.to_string(),
            gpu.overall_percent,
            Arc::clone(&cache.gpu_percent),
        )
    };

    v_flex()
        .gap_5()
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(px(20.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(heading),
                                )
                                .child(
                                    div()
                                        .font_features(tabular_font_features())
                                        .text_size(px(20.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(p.chart_gpu)
                                        .child(format_percent(pct)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(12.5))
                                .text_color(p.text_muted)
                                .child(ellipsis_text(model_name)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .when_some(selected, |el, ad| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .font_features(tabular_font_features())
                                    .text_size(px(11.5))
                                    .text_color(p.text_muted)
                                    .child(format!(
                                        "LUID {:08X}:{:08X}",
                                        ad.luid_high as u32, ad.luid_low
                                    )),
                            )
                        })
                        .child(perf_copy_summary_button(
                            "perf-copy-gpu",
                            format_performance_summary(
                                &app.snapshot,
                                &PerfResource::Gpu(gpu_idx),
                                app.prefs.language,
                            ),
                            app.prefs.language,
                            cx.entity(),
                        )),
                ),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(chart_axis_header(s.perf_utilization, "100%", p))
                .child(div().h(px(220.0)).w_full().child(area_chart(ChartConfig {
                    primary: series,
                    secondary: None,
                    capacity: DEFAULT_HISTORY_CAPACITY,
                    max_value: 100.0,
                    scroll_lag: t,
                    primary_color: p.chart_gpu,
                    secondary_color: p.chart_gpu,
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
        .when_some(selected, |el, ad| {
            let ded_pct = if ad.dedicated_vram_total_bytes > 0 {
                ((ad.dedicated_vram_used_bytes as f64 / ad.dedicated_vram_total_bytes as f64)
                    * 100.0) as f32
            } else {
                0.0
            };
            let shr_pct = if ad.shared_vram_total_bytes > 0 {
                ((ad.shared_vram_used_bytes as f64 / ad.shared_vram_total_bytes as f64) * 100.0)
                    as f32
            } else {
                0.0
            };

            el.child(Divider::horizontal().color(p.divider))
                .child(
                    div()
                        .grid()
                        .grid_cols(gpu_engine_grid_cols(detail_w))
                        .gap_x_4()
                        .gap_y_3()
                        .child(engine_meter("3D", ad.engine_3d_percent, p.chart_gpu, p))
                        .child(engine_meter(
                            s.perf_copy,
                            ad.engine_copy_percent,
                            p.chart_cpu,
                            p,
                        ))
                        .child(engine_meter(
                            s.perf_video_decode,
                            ad.engine_video_decode_percent,
                            p.chart_disk,
                            p,
                        ))
                        .child(engine_meter(
                            s.perf_video_encode,
                            ad.engine_video_encode_percent,
                            p.chart_network_tx,
                            p,
                        ))
                        .child(engine_meter(
                            s.perf_compute,
                            ad.engine_compute_percent,
                            p.chart_memory,
                            p,
                        )),
                )
                .child({
                    let dedicated = vram_meter(
                        s.perf_dedicated_vram,
                        ad.dedicated_vram_used_bytes,
                        ad.dedicated_vram_total_bytes,
                        ded_pct,
                        p.chart_gpu,
                        p,
                    );
                    let shared = vram_meter(
                        s.perf_shared_vram,
                        ad.shared_vram_used_bytes,
                        ad.shared_vram_total_bytes,
                        shr_pct,
                        p.chart_memory,
                        p,
                    );
                    if gpu_vram_grid_cols(detail_w) >= 2 {
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_4()
                            .child(dedicated)
                            .child(shared)
                            .into_any_element()
                    } else {
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(dedicated)
                            .child(shared)
                            .into_any_element()
                    }
                })
        })
}

fn chart_axis_header(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .justify_between()
        .text_size(px(11.5))
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(
            div()
                .font_features(tabular_font_features())
                .child(right.to_string()),
        )
}

fn chart_axis_footer(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .justify_between()
        .font_features(tabular_font_features())
        .text_size(px(11.0))
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(right.to_string())
}

fn section_heading(title: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .text_size(px(13.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_primary)
        .child(title)
}

fn metric_readout(
    label: &'static str,
    value: String,
    accent: Option<Hsla>,
    p: &ThemePalette,
) -> impl IntoElement {
    v_flex()
        .gap(px(2.0))
        .min_w_0()
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .whitespace_nowrap()
                .font_features(tabular_font_features())
                .text_size(px(15.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent.unwrap_or(p.text_primary))
                .child(value),
        )
}

fn legend_dot(color: Hsla, text: String, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_1p5()
        .flex_shrink_0()
        .whitespace_nowrap()
        .child(div().flex_shrink_0().size(px(8.0)).rounded_full().bg(color))
        .child(div().text_color(p.text_secondary).child(text))
}

fn engine_meter(label: &'static str, pct: f32, color: Hsla, p: &ThemePalette) -> impl IntoElement {
    v_flex()
        .gap_1p5()
        .min_w_0()
        .child(
            h_flex()
                .justify_between()
                .gap_1()
                .text_size(px(11.5))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_font_features())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(format_percent_int(pct)),
                ),
        )
        .child(Progress::new().h(px(5.0)).bg(color).value(pct))
}

fn vram_meter(
    label: &'static str,
    used: u64,
    total: u64,
    pct: f32,
    color: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    v_flex()
        .gap_1p5()
        .min_w_0()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .text_size(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .font_features(tabular_font_features())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(format!("{} / {}", format_bytes(used), format_bytes(total))),
                ),
        )
        .child(Progress::new().h(px(6.0)).bg(color).value(pct))
}

fn perf_copy_summary_button(
    id: &'static str,
    summary: String,
    lang: Language,
    entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Copy))
        .label(s.perf_copy_summary)
        .on_click(move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(summary.clone()));
            entity.update(cx, |this, cx| {
                this.notify_subtle_info(
                    tr(this.prefs.language).notif_copied_perf_summary,
                    window,
                    cx,
                );
            });
        })
}

/// Formats a concise multi-line hardware/telemetry summary for copying from Performance view.
#[must_use]
pub(crate) fn format_performance_summary(
    snap: &SystemSnapshot,
    resource: &PerfResource,
    lang: Language,
) -> String {
    let s = tr(lang);
    match resource {
        PerfResource::Cpu => {
            let cpu = &snap.cpu;
            let spd = if cpu.current_speed_mhz > 0 {
                format_mhz(cpu.current_speed_mhz)
            } else {
                format_mhz(cpu.static_info.base_speed_mhz)
            };
            format!(
                "{}: {} ({:.1}%)\nSpeed: {spd} | Cores: {} / {} | Processes: {} | Threads: {} | Handles: {} | Uptime: {}",
                s.perf_cpu,
                cpu.static_info.model_name,
                cpu.total_percent,
                cpu.static_info.physical_cores,
                cpu.static_info.logical_processors,
                format_count(snap.processes.iter().filter(|p| p.pid != 0).count() as u64),
                format_count(u64::from(cpu.thread_count)),
                format_count(u64::from(cpu.handle_count)),
                format_uptime(cpu.uptime_seconds),
            )
        }
        PerfResource::Memory => {
            let mem = &snap.memory;
            format!(
                "{}: {:.1}% ({} / {})\nAvailable: {} | Committed: {} / {} | Cached: {}",
                s.perf_memory,
                mem.usage_percent,
                format_bytes(mem.in_use_bytes),
                format_bytes(mem.total_physical_bytes),
                format_bytes(mem.available_bytes),
                format_bytes(mem.commit_used_bytes),
                format_bytes(mem.commit_limit_bytes),
                format_bytes(mem.cached_bytes),
            )
        }
        PerfResource::Disk(disk_name) => {
            let selected = if disk_name.is_empty() {
                snap.disk.disks.first()
            } else {
                snap.disk
                    .disks
                    .iter()
                    .find(|d| d.name == *disk_name)
                    .or_else(|| snap.disk.disks.first())
            };
            if let Some(d) = selected {
                format!(
                    "{} ({}): {:.1}% active\nModel: {} | Read: {} | Write: {} | Avg response: {:.1} ms",
                    format_disk_title(&d.name, s.perf_disk),
                    d.media_type,
                    d.active_percent,
                    d.model,
                    format_rate(d.read_bytes_per_sec),
                    format_rate(d.write_bytes_per_sec),
                    d.avg_response_ms,
                )
            } else {
                format!(
                    "{}: {:.1}% active | Read: {} | Write: {}",
                    s.perf_disk,
                    snap.disk.total_active_percent,
                    format_rate(snap.disk.total_read_bytes_per_sec),
                    format_rate(snap.disk.total_write_bytes_per_sec),
                )
            }
        }
        PerfResource::Network(luid) => {
            let selected = if *luid == 0 {
                snap.network.interfaces.first()
            } else {
                snap.network
                    .interfaces
                    .iter()
                    .find(|a| a.interface_luid == *luid)
                    .or_else(|| snap.network.interfaces.first())
            };
            if let Some(ad) = selected {
                let name = if ad.alias.is_empty() {
                    &ad.description
                } else {
                    &ad.alias
                };
                format!(
                    "{} ({name}): Receive {} | Send {} | Link: {}",
                    s.perf_network,
                    format_network_bps(ad.recv_bytes_per_sec),
                    format_network_bps(ad.sent_bytes_per_sec),
                    format_link_speed(ad.link_speed_bps),
                )
            } else {
                format!(
                    "{}: Receive {} | Send {}",
                    s.perf_network,
                    format_network_bps(snap.network.total_recv_bytes_per_sec),
                    format_network_bps(snap.network.total_sent_bytes_per_sec),
                )
            }
        }
        PerfResource::Gpu(gpu_idx) => {
            let selected = snap
                .gpu
                .adapters
                .get(*gpu_idx)
                .or_else(|| snap.gpu.adapters.first());
            if let Some(ad) = selected {
                format!(
                    "{} {gpu_idx}: {} ({:.1}%)\nDedicated VRAM: {} / {} | Shared: {} / {}",
                    s.perf_gpu,
                    ad.name,
                    ad.overall_percent,
                    format_bytes(ad.dedicated_vram_used_bytes),
                    format_bytes(ad.dedicated_vram_total_bytes),
                    format_bytes(ad.shared_vram_used_bytes),
                    format_bytes(ad.shared_vram_total_bytes),
                )
            } else {
                format!("{}: {:.1}%", s.perf_gpu, snap.gpu.overall_percent)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_window_label_scales_with_poll_interval() {
        assert_eq!(history_window_label(60, 500, Language::En), "30 seconds");
        assert_eq!(history_window_label(60, 1000, Language::En), "60 seconds");
        assert_eq!(history_window_label(60, 2000, Language::En), "120 seconds");
        assert_eq!(history_window_label(1, 0, Language::En), "1 second");
        assert_eq!(history_window_label(60, 1000, Language::Ru), "60 секунд");
    }

    #[test]
    fn disk_title_and_letters_parse_cleanly() {
        assert_eq!(format_disk_title("1 C:", "Disk"), "Disk 1 (C:)");
        assert_eq!(format_disk_title("0", "Диск"), "Диск 0");
        assert_eq!(format_disk_title("2 D: E:", "Disk"), "Disk 2 (D: E:)");
        assert_eq!(disk_drive_letters("2 D: E:"), vec!['D', 'E']);
        assert!(disk_drive_letters("0").is_empty());
    }

    #[test]
    fn gpu_and_metric_grids_adapt_to_prevent_overlap_and_truncation() {
        // Screenshot 3 width (~544px detail pane at 900px window + collapsed sidebar)
        assert_eq!(gpu_engine_grid_cols(544.0), 3);
        assert_eq!(gpu_vram_grid_cols(544.0), 1);

        // Narrowest 900px window with expanded sidebar (~368px detail pane)
        assert_eq!(gpu_engine_grid_cols(368.0), 2);
        assert_eq!(gpu_vram_grid_cols(368.0), 1);
        assert_eq!(perf_metric_grid_cols(368.0), 2);

        // Default 1260px window with collapsed sidebar (~904px detail pane)
        assert_eq!(gpu_engine_grid_cols(904.0), 5);
        assert_eq!(gpu_vram_grid_cols(904.0), 2);
        assert_eq!(perf_metric_grid_cols(904.0), 3);

        // Disk/Network headers stack below 560px to prevent legend-on-title overlap
        assert!(perf_detail_header_stacks(368.0));
        assert!(perf_detail_header_stacks(544.0));
        assert!(!perf_detail_header_stacks(560.0));
        assert!(!perf_detail_header_stacks(904.0));

        // Logical processors tile grid adapts to narrow panes without crowding `CPU 15 100%`
        assert_eq!(per_core_grid_cols(12, 904.0), 4);
        assert_eq!(per_core_grid_cols(12, 368.0), 3);
        assert_eq!(per_core_grid_cols(24, 368.0), 3);
        assert_eq!(per_core_grid_cols(24, 904.0), 6);
        assert_eq!(per_core_grid_cols(4, 904.0), 2);

        // High-DPI (1080p @ 200% = 960px logical, 1080p @ 150% = 1280px logical) rail width
        assert_eq!(perf_rail_width(960.0, 228.0), PERF_RAIL_WIDTH_COMPACT);
        assert_eq!(perf_rail_width(960.0, 52.0), PERF_RAIL_WIDTH_WIDE);
        assert_eq!(perf_rail_width(1280.0, 228.0), PERF_RAIL_WIDTH_WIDE);
    }

    #[test]
    fn performance_summary_formats_all_five_resources_cleanly() {
        use sys_core::telemetry::{
            GpuAdapterTelemetry, NetworkInterfaceTelemetry, PhysicalDiskTelemetry,
        };

        let mut snap = SystemSnapshot::default();
        snap.cpu.static_info.model_name = "Ryzen 5 5600".to_string();
        snap.cpu.static_info.physical_cores = 6;
        snap.cpu.static_info.logical_processors = 12;
        snap.cpu.total_percent = 14.5;
        snap.cpu.current_speed_mhz = 4200;
        snap.memory.usage_percent = 50.0;
        snap.memory.total_physical_bytes = 32 * 1024 * 1024 * 1024;
        snap.memory.in_use_bytes = 16 * 1024 * 1024 * 1024;
        snap.disk.disks.push(PhysicalDiskTelemetry {
            name: "0 C:".to_string(),
            model: "NVMe SSD".to_string(),
            media_type: "SSD".to_string(),
            active_percent: 3.5,
            read_bytes_per_sec: 1024 * 1024,
            write_bytes_per_sec: 512 * 1024,
            avg_response_ms: 0.4,
            queue_length: 0.0,
        });
        snap.network.interfaces.push(NetworkInterfaceTelemetry {
            interface_luid: 42,
            alias: "Ethernet".to_string(),
            description: "Realtek PCIe".to_string(),
            recv_bytes_per_sec: 125_000,
            sent_bytes_per_sec: 25_000,
            link_speed_bps: 1_000_000_000,
            is_up: true,
            ..NetworkInterfaceTelemetry::default()
        });
        snap.gpu.adapters.push(GpuAdapterTelemetry {
            name: "Radeon RX 6700 XT".to_string(),
            overall_percent: 7.5,
            dedicated_vram_used_bytes: 2 * 1024 * 1024 * 1024,
            dedicated_vram_total_bytes: 12 * 1024 * 1024 * 1024,
            ..GpuAdapterTelemetry::default()
        });

        let cpu_s = format_performance_summary(&snap, &PerfResource::Cpu, Language::En);
        assert!(cpu_s.contains("Ryzen 5 5600") && cpu_s.contains("14.5%"));

        let mem_s = format_performance_summary(&snap, &PerfResource::Memory, Language::En);
        assert!(mem_s.contains("50.0%"));

        let disk_s = format_performance_summary(
            &snap,
            &PerfResource::Disk("0 C:".to_string()),
            Language::En,
        );
        assert!(disk_s.contains("NVMe SSD") && disk_s.contains("3.5%"));

        let net_s = format_performance_summary(&snap, &PerfResource::Network(42), Language::En);
        assert!(net_s.contains("Ethernet"));

        let gpu_s = format_performance_summary(&snap, &PerfResource::Gpu(0), Language::En);
        assert!(gpu_s.contains("Radeon RX 6700 XT") && gpu_s.contains("7.5%"));
    }
}
