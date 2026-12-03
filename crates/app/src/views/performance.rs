//! Performance dashboard: live sparkline resource rail (CPU, Memory, Disk, Network, GPU)
//! paired with GPU-accelerated 60-second area charts, per-core CPU grid, memory composition bar,
//! physical disks & logical volumes, network interfaces, and DXGI/PDH GPU engine & VRAM panels.

use gpui::{Context, Hsla, IntoElement, div, prelude::*, px, relative};

use crate::app::{CpuChartView, PerfResource, RustMgrApp};
use crate::components::charts::{ChartConfig, area_chart, auto_scale_max, sparkline};
use crate::format::{
    format_bytes, format_count, format_link_speed, format_mhz, format_network_bps,
    format_nonneg_1dp, format_percent, format_percent_int, format_rate, format_uptime,
};
use crate::theme::{ThemePalette, ThemeStyle};

/// Computes the real rolling chart duration label from buffer capacity and active polling interval.
fn history_window_label(capacity: usize, poll_interval_ms: u64) -> String {
    let secs = ((capacity as u64).saturating_mul(poll_interval_ms.max(50)) / 1000).max(1);
    if secs == 1 {
        "1 second".to_string()
    } else {
        format!("{secs} seconds")
    }
}

/// Renders the full Performance master-detail dashboard.
pub fn render_performance_view(
    app: &RustMgrApp,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = &app.palette;

    div()
        .flex()
        .flex_row()
        .size_full()
        .p(p.panel_gap)
        .gap(p.panel_gap)
        .overflow_hidden()
        .child(render_resource_rail(app, p, cx))
        .child(
            div()
                .id(("perf-detail-scroll", app.perf_resource as usize))
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .p_4()
                .gap_4()
                .rounded(p.radius_card)
                .bg(p.panel_bg)
                .border_1()
                .border_color(p.border_specular)
                .shadow(p.card_shadow.clone())
                .child(match app.perf_resource {
                    PerfResource::Cpu => render_cpu_detail(app, p, cx).into_any_element(),
                    PerfResource::Memory => render_memory_detail(app, p).into_any_element(),
                    PerfResource::Disk => render_disk_detail(app, p).into_any_element(),
                    PerfResource::Network => render_network_detail(app, p).into_any_element(),
                    PerfResource::Gpu => render_gpu_detail(app, p).into_any_element(),
                }),
        )
}

fn render_resource_rail(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let snap = &app.snapshot;
    let hist = &snap.history;

    let cpu_sub = format!(
        "{}  ·  {} cores",
        format_percent(snap.cpu.total_percent),
        snap.cpu.static_info.logical_processors
    );
    let mem_sub = format!(
        "{} / {} ({})",
        format_bytes(snap.memory.in_use_bytes),
        format_bytes(snap.memory.total_physical_bytes),
        format_percent_int(snap.memory.usage_percent),
    );
    let disk_rw = snap
        .disk
        .total_read_bytes_per_sec
        .saturating_add(snap.disk.total_write_bytes_per_sec);
    let disk_sub = format!(
        "{}  ·  {}",
        format_percent_int(snap.disk.total_active_percent),
        format_rate(disk_rw)
    );
    let net_sub = format!(
        "↓ {}  ↑ {}",
        format_network_bps(snap.network.total_recv_bytes_per_sec),
        format_network_bps(snap.network.total_sent_bytes_per_sec)
    );
    let gpu_sub = if let Some(first) = snap.gpu.adapters.first() {
        format!(
            "{}  ·  {} / {}",
            format_percent_int(snap.gpu.overall_percent),
            format_bytes(first.dedicated_vram_used_bytes),
            format_bytes(first.dedicated_vram_total_bytes),
        )
    } else {
        format_percent_int(snap.gpu.overall_percent)
    };

    let net_recv_f32: Vec<f32> = hist
        .network_recv_bytes_per_sec
        .iter()
        .map(|&v| v as f32)
        .collect();
    let net_sent_f32: Vec<f32> = hist
        .network_sent_bytes_per_sec
        .iter()
        .map(|&v| v as f32)
        .collect();
    let net_max = auto_scale_max(&net_recv_f32, Some(&net_sent_f32), 64.0 * 1024.0);
    let net_total_bps = snap
        .network
        .total_recv_bytes_per_sec
        .saturating_add(snap.network.total_sent_bytes_per_sec);

    let card = |id: &'static str,
                resource: PerfResource,
                title: &'static str,
                primary_val: String,
                subtitle: String,
                series: Vec<f32>,
                secondary: Option<(Vec<f32>, Hsla)>,
                cap: usize,
                max_val: f32,
                color: Hsla| {
        let active = app.perf_resource == resource;
        let chart_el = match secondary {
            Some((sec, sec_color)) => area_chart(ChartConfig {
                primary: series,
                secondary: Some(sec),
                capacity: cap,
                max_value: max_val,
                primary_color: color,
                secondary_color: sec_color,
                grid_color: color.alpha(0.32),
                border_color: color.alpha(0.32),
                bg_color: p.input_bg,
                stroke_width: 1.5,
                show_grid: false,
                dashed_grid: false,
                radius: px(5.0),
            })
            .into_any_element(),
            None => sparkline(
                series,
                cap,
                max_val,
                color,
                p.input_bg,
                color.alpha(0.32),
                px(5.0),
            )
            .into_any_element(),
        };
        div()
            .id(id)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .p_2p5()
            .rounded(p.radius_card)
            .bg(if active {
                p.accent_soft
            } else {
                p.card_bg
            })
            .border_1()
            .border_color(if active {
                p.accent_border
            } else {
                p.border_subtle
            })
            .cursor_pointer()
            .hover(|s| {
                if active {
                    s
                } else {
                    s.bg(p.row_hover_bg).border_color(p.border_strong)
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.perf_resource = resource;
                cx.notify();
            }))
            .when(active && p.use_left_nav_pill, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(2.0))
                        .top(px(12.0))
                        .bottom(px(12.0))
                        .w(px(3.0))
                        .rounded_full()
                        .bg(color),
                )
            })
            .child(div().w(px(74.0)).h(px(46.0)).flex_shrink_0().child(chart_el))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_baseline()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .font_family(p.font_mono)
                                    .text_size(px(12.5))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(color)
                                    .child(primary_val),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(p.font_mono)
                            .text_size(px(10.5))
                            .text_color(p.text_secondary)
                            .child(subtitle),
                    ),
            )
    };

    div()
        .id("perf-resource-rail")
        .flex()
        .flex_col()
        .w(px(268.0))
        .flex_shrink_0()
        .h_full()
        .overflow_y_scroll()
        .gap_2()
        .child(card(
            "rail-cpu",
            PerfResource::Cpu,
            "CPU",
            format_percent_int(snap.cpu.total_percent),
            cpu_sub,
            hist.cpu_total.to_vec(),
            None,
            hist.cpu_total.capacity(),
            100.0,
            p.chart_cpu,
        ))
        .child(card(
            "rail-memory",
            PerfResource::Memory,
            "Memory",
            format_percent_int(snap.memory.usage_percent),
            mem_sub,
            hist.memory_percent.to_vec(),
            None,
            hist.memory_percent.capacity(),
            100.0,
            p.chart_memory,
        ))
        .child(card(
            "rail-disk",
            PerfResource::Disk,
            "Disk",
            format_percent_int(snap.disk.total_active_percent),
            disk_sub,
            hist.disk_active_percent.to_vec(),
            None,
            hist.disk_active_percent.capacity(),
            100.0,
            p.chart_disk,
        ))
        .child(card(
            "rail-network",
            PerfResource::Network,
            "Network",
            format_network_bps(net_total_bps),
            net_sub,
            net_recv_f32,
            Some((net_sent_f32, p.chart_network_tx)),
            hist.network_recv_bytes_per_sec.capacity(),
            net_max,
            p.chart_network_rx,
        ))
        .child(card(
            "rail-gpu",
            PerfResource::Gpu,
            "GPU",
            format_percent_int(snap.gpu.overall_percent),
            gpu_sub,
            hist.gpu_percent.to_vec(),
            None,
            hist.gpu_percent.capacity(),
            100.0,
            p.chart_gpu,
        ))
}

fn render_cpu_detail(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let cpu = &app.snapshot.cpu;
    let hist = &app.snapshot.history;
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;

    let toggle_btn = |id: &'static str, view: CpuChartView, label: &'static str| {
        let active = app.cpu_chart_view == view;
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .rounded(p.radius_control)
            .bg(if active { p.accent_soft } else { p.input_bg })
            .border_1()
            .border_color(if active {
                p.accent_border
            } else {
                p.border_subtle
            })
            .cursor_pointer()
            .text_size(px(11.5))
            .font_weight(if active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if active { p.accent } else { p.text_secondary })
            .hover(|s| {
                if active {
                    s
                } else {
                    s.bg(p.row_hover_bg).text_color(p.text_primary)
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.cpu_chart_view = view;
                cx.notify();
            }))
            .child(label)
    };

    let window_lbl = history_window_label(hist.cpu_total.capacity(), app.prefs.poll_interval_ms);

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            // Header row
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_baseline()
                                .gap_3()
                                .child(
                                    div()
                                        .text_size(px(22.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(p.text_primary)
                                        .child("CPU"),
                                )
                                .child(
                                    div()
                                        .font_family(p.font_mono)
                                        .text_size(px(20.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(p.chart_cpu)
                                        .child(format_percent(cpu.total_percent)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.text_secondary)
                                .child(cpu.static_info.model_name.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_shrink_0()
                        .gap_1p5()
                        .child(toggle_btn("cpu-overall", CpuChartView::Overall, "Overall"))
                        .child(toggle_btn(
                            "cpu-percore",
                            CpuChartView::PerCore,
                            "Logical processors",
                        )),
                ),
        )
        .child(match app.cpu_chart_view {
            CpuChartView::Overall => div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(chart_axis_header("Utilization (%)", "100%", p))
                .child(div().h(px(210.0)).w_full().child(area_chart(ChartConfig {
                    primary: hist.cpu_total.to_vec(),
                    secondary: None,
                    capacity: hist.cpu_total.capacity(),
                    max_value: 100.0,
                    primary_color: p.chart_cpu,
                    secondary_color: p.chart_cpu_kernel,
                    grid_color: p.chart_grid,
                    border_color: p.chart_cpu.alpha(0.35),
                    bg_color: p.input_bg,
                    stroke_width: 2.0,
                    show_grid: true,
                    dashed_grid,
                    radius: p.radius_control,
                })))
                .child(chart_axis_footer(&window_lbl, "0%", p))
                .into_any_element(),
            CpuChartView::PerCore => {
                let cap = hist.cpu_total.capacity();
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .children(cpu.per_core_percent.iter().enumerate().map(|(i, &pct)| {
                        let series = hist
                            .cpu_per_core
                            .get(i)
                            .map(|rb| rb.to_vec())
                            .unwrap_or_default();
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(148.0))
                            .p_2()
                            .gap_1p5()
                            .rounded(p.radius_control)
                            .bg(p.card_surface())
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .font_family(p.font_mono)
                                    .text_size(px(11.0))
                                    .child(div().text_color(p.text_muted).child(format!("CPU {i}")))
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(format_percent_int(pct)),
                                    ),
                            )
                            .child(div().h(px(48.0)).w_full().child(sparkline(
                                series,
                                cap,
                                100.0,
                                p.chart_cpu,
                                p.input_bg,
                                p.chart_cpu.alpha(0.28),
                                px(4.0),
                            )))
                    }))
                    .into_any_element()
            }
        })
        .child(
            // Stat grid
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2p5()
                .child(stat_card(
                    "Utilization",
                    format_percent(cpu.total_percent),
                    Some(p.chart_cpu),
                    p,
                ))
                .child(stat_card("User time", format_percent(cpu.user_percent), None, p))
                .child(stat_card(
                    "Kernel time",
                    format_percent(cpu.kernel_percent),
                    Some(p.chart_cpu_kernel),
                    p,
                ))
                .child(stat_card("DPC time", format_percent(cpu.dpc_percent), None, p))
                .child(stat_card(
                    "Interrupts",
                    format_percent(cpu.interrupt_percent),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Base speed",
                    format_mhz(cpu.static_info.base_speed_mhz),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Physical cores",
                    cpu.static_info.physical_cores.to_string(),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Logical processors",
                    cpu.static_info.logical_processors.to_string(),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Processes",
                    format_count(u64::from(cpu.process_count)),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Threads",
                    format_count(u64::from(cpu.thread_count)),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Handles",
                    format_count(u64::from(cpu.handle_count)),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Up time",
                    format_uptime(cpu.uptime_seconds),
                    None,
                    p,
                )),
        )
}

fn render_memory_detail(app: &RustMgrApp, p: &ThemePalette) -> impl IntoElement {
    let mem = &app.snapshot.memory;
    let hist = &app.snapshot.history;
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;

    let total = mem.total_physical_bytes.max(1) as f32;
    let in_use_frac = (mem.in_use_bytes as f32 / total).clamp(0.0, 1.0);
    let cached_clamped = mem.cached_bytes.min(mem.available_bytes);
    let free_bytes = mem.available_bytes.saturating_sub(cached_clamped);
    let cached_frac = (cached_clamped as f32 / total).clamp(0.0, 1.0 - in_use_frac);
    let free_frac = (1.0 - in_use_frac - cached_frac).max(0.0);
    let window_lbl = history_window_label(hist.memory_percent.capacity(), app.prefs.poll_interval_ms);

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(22.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child("Memory"),
                        )
                        .child(
                            div()
                                .font_family(p.font_mono)
                                .text_size(px(20.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.chart_memory)
                                .child(format_percent(mem.usage_percent)),
                        ),
                )
                .child(
                    div()
                        .font_family(p.font_mono)
                        .text_size(px(13.0))
                        .text_color(p.text_secondary)
                        .child(format!(
                            "{} / {}",
                            format_bytes(mem.in_use_bytes),
                            format_bytes(mem.total_physical_bytes)
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(chart_axis_header(
                    "Memory usage",
                    &format_bytes(mem.total_physical_bytes),
                    p,
                ))
                .child(div().h(px(200.0)).w_full().child(area_chart(ChartConfig {
                    primary: hist.memory_percent.to_vec(),
                    secondary: None,
                    capacity: hist.memory_percent.capacity(),
                    max_value: 100.0,
                    primary_color: p.chart_memory,
                    secondary_color: p.chart_memory,
                    grid_color: p.chart_grid,
                    border_color: p.chart_memory.alpha(0.35),
                    bg_color: p.input_bg,
                    stroke_width: 2.0,
                    show_grid: true,
                    dashed_grid,
                    radius: p.radius_control,
                })))
                .child(chart_axis_footer(&window_lbl, "0", p)),
        )
        .child(
            // Memory composition bar
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(p.radius_control)
                .bg(p.card_surface())
                .border_1()
                .border_color(p.border_subtle)
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child("Memory composition"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .h(px(18.0))
                        .w_full()
                        .rounded(px(4.0))
                        .overflow_hidden()
                        .bg(p.input_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(div().h_full().w(relative(in_use_frac)).bg(p.chart_memory))
                        .child(
                            div()
                                .h_full()
                                .w(relative(cached_frac))
                                .bg(p.chart_memory.alpha(0.38)),
                        )
                        .child(div().h_full().w(relative(free_frac)).bg(gpui::transparent_black())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_x_4()
                        .gap_y_1()
                        .text_size(px(11.0))
                        .text_color(p.text_secondary)
                        .child(legend_dot(
                            p.chart_memory,
                            format!("In use ({})", format_bytes(mem.in_use_bytes)),
                            p,
                        ))
                        .child(legend_dot(
                            p.chart_memory.alpha(0.45),
                            format!("Cached ({})", format_bytes(cached_clamped)),
                            p,
                        ))
                        .child(legend_dot(
                            p.border_strong,
                            format!("Free ({})", format_bytes(free_bytes)),
                            p,
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2p5()
                .child(stat_card(
                    "In use",
                    format_bytes(mem.in_use_bytes),
                    Some(p.chart_memory),
                    p,
                ))
                .child(stat_card("Available", format_bytes(mem.available_bytes), None, p))
                .child(stat_card(
                    "Committed",
                    format!(
                        "{} / {}",
                        format_bytes(mem.commit_used_bytes),
                        format_bytes(mem.commit_limit_bytes)
                    ),
                    None,
                    p,
                ))
                .child(stat_card("Cached", format_bytes(mem.cached_bytes), None, p))
                .child(stat_card(
                    "Paged pool",
                    format_bytes(mem.paged_pool_bytes),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Non-paged pool",
                    format_bytes(mem.non_paged_pool_bytes),
                    None,
                    p,
                ))
                .child(stat_card(
                    "Total physical",
                    format_bytes(mem.total_physical_bytes),
                    None,
                    p,
                ))
                .child(stat_card("Page size", format_bytes(mem.page_size_bytes), None, p)),
        )
}

fn render_disk_detail(app: &RustMgrApp, p: &ThemePalette) -> impl IntoElement {
    let disk = &app.snapshot.disk;
    let hist = &app.snapshot.history;
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;

    let tp_series: Vec<f32> = hist
        .disk_throughput_bytes_per_sec
        .iter()
        .map(|&v| v as f32)
        .collect();
    let tp_max = auto_scale_max(&tp_series, None, 1024.0 * 1024.0);
    let window_lbl =
        history_window_label(hist.disk_active_percent.capacity(), app.prefs.poll_interval_ms);

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(22.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child("Disk"),
                        )
                        .child(
                            div()
                                .font_family(p.font_mono)
                                .text_size(px(20.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.chart_disk)
                                .child(format_percent(disk.total_active_percent)),
                        ),
                )
                .child(
                    div()
                        .font_family(p.font_mono)
                        .text_size(px(12.5))
                        .text_color(p.text_secondary)
                        .child(format!(
                            "Read {}  ·  Write {}",
                            format_rate(disk.total_read_bytes_per_sec),
                            format_rate(disk.total_write_bytes_per_sec)
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(240.0))
                        .gap_1p5()
                        .child(chart_axis_header("Active time (%)", "100%", p))
                        .child(div().h(px(165.0)).w_full().child(area_chart(ChartConfig {
                            primary: hist.disk_active_percent.to_vec(),
                            secondary: None,
                            capacity: hist.disk_active_percent.capacity(),
                            max_value: 100.0,
                            primary_color: p.chart_disk,
                            secondary_color: p.chart_disk_secondary,
                            grid_color: p.chart_grid,
                            border_color: p.chart_disk.alpha(0.35),
                            bg_color: p.input_bg,
                            stroke_width: 2.0,
                            show_grid: true,
                            dashed_grid,
                            radius: p.radius_control,
                        })))
                        .child(chart_axis_footer(&window_lbl, "0%", p)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(240.0))
                        .gap_1p5()
                        .child(chart_axis_header(
                            "Disk transfer rate",
                            &format_rate(tp_max as u64),
                            p,
                        ))
                        .child(div().h(px(165.0)).w_full().child(area_chart(ChartConfig {
                            primary: tp_series,
                            secondary: None,
                            capacity: hist.disk_throughput_bytes_per_sec.capacity(),
                            max_value: tp_max,
                            primary_color: p.chart_disk_secondary,
                            secondary_color: p.chart_disk,
                            grid_color: p.chart_grid,
                            border_color: p.chart_disk_secondary.alpha(0.35),
                            bg_color: p.input_bg,
                            stroke_width: 2.0,
                            show_grid: true,
                            dashed_grid,
                            radius: p.radius_control,
                        })))
                        .child(chart_axis_footer(&window_lbl, "0 B/s", p)),
                ),
        )
        .when(!disk.disks.is_empty(), |el| {
            el.child(section_heading("Physical Disks (PDH)", p)).child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2p5()
                    .children(disk.disks.iter().map(|d| {
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(240.0))
                            .max_w(px(360.0))
                            .p_3()
                            .gap_2()
                            .rounded(p.radius_control)
                            .bg(p.card_surface())
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(format!("Disk {}", d.name)),
                                    )
                                    .child(
                                        div()
                                            .font_family(p.font_mono)
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(p.chart_disk)
                                            .child(format_percent(d.active_percent)),
                                    ),
                            )
                            .child(progress_bar(d.active_percent / 100.0, p.chart_disk, p))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .gap_2()
                                    .font_family(p.font_mono)
                                    .text_size(px(11.0))
                                    .text_color(p.text_secondary)
                                    .child(format!("R: {}", format_rate(d.read_bytes_per_sec)))
                                    .child(format!("W: {}", format_rate(d.write_bytes_per_sec))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .gap_2()
                                    .font_family(p.font_mono)
                                    .text_size(px(10.5))
                                    .text_color(p.text_muted)
                                    .child(format!(
                                        "Latency: {} ms",
                                        format_nonneg_1dp(f64::from(d.avg_response_ms))
                                    ))
                                    .child(format!(
                                        "Queue: {}",
                                        format_nonneg_1dp(f64::from(d.queue_length))
                                    )),
                            )
                    })),
            )
        })
        .when(!disk.volumes.is_empty(), |el| {
            el.child(section_heading("Logical Volumes", p)).child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2p5()
                    .children(disk.volumes.iter().map(|vol| {
                        let used = vol.total_bytes.saturating_sub(vol.free_bytes);
                        let frac = if vol.total_bytes > 0 {
                            (used as f64 / vol.total_bytes as f64) as f32
                        } else {
                            0.0
                        };
                        let bar_color = if frac > 0.90 {
                            p.danger
                        } else if frac > 0.75 {
                            p.warning
                        } else {
                            p.chart_disk
                        };
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(270.0))
                            .max_w(px(380.0))
                            .p_3()
                            .gap_2()
                            .rounded(p.radius_control)
                            .bg(p.card_surface())
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .font_family(p.font_mono)
                                            .text_size(px(13.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.text_primary)
                                            .child(vol.root_path.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.0))
                                            .rounded(p.radius_badge)
                                            .bg(p.elevated_bg)
                                            .text_size(px(10.0))
                                            .text_color(p.text_muted)
                                            .child(vol.drive_type.clone()),
                                    ),
                            )
                            .child(progress_bar(frac, bar_color, p))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .justify_between()
                                    .gap_2()
                                    .font_family(p.font_mono)
                                    .text_size(px(10.5))
                                    .text_color(p.text_secondary)
                                    .child(format!(
                                        "{} / {}",
                                        format_bytes(used),
                                        format_bytes(vol.total_bytes)
                                    ))
                                    .child(format!("{} free", format_bytes(vol.free_bytes))),
                            )
                    })),
            )
        })
}

fn render_network_detail(app: &RustMgrApp, p: &ThemePalette) -> impl IntoElement {
    let net = &app.snapshot.network;
    let hist = &app.snapshot.history;
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;

    let rx: Vec<f32> = hist
        .network_recv_bytes_per_sec
        .iter()
        .map(|&v| v as f32)
        .collect();
    let tx: Vec<f32> = hist
        .network_sent_bytes_per_sec
        .iter()
        .map(|&v| v as f32)
        .collect();
    let max_bps = auto_scale_max(&rx, Some(&tx), 125_000.0); // floor 1 Mbps
    let window_lbl = history_window_label(
        hist.network_recv_bytes_per_sec.capacity(),
        app.prefs.poll_interval_ms,
    );

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child("Network"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_4()
                        .font_family(p.font_mono)
                        .text_size(px(12.5))
                        .child(legend_dot(
                            p.chart_network_rx,
                            format!("Receive {}", format_network_bps(net.total_recv_bytes_per_sec)),
                            p,
                        ))
                        .child(legend_dot(
                            p.chart_network_tx,
                            format!("Send {}", format_network_bps(net.total_sent_bytes_per_sec)),
                            p,
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(chart_axis_header(
                    "Throughput (solid = receive, dashed = send)",
                    &format_network_bps(max_bps as u64),
                    p,
                ))
                .child(div().h(px(200.0)).w_full().child(area_chart(ChartConfig {
                    primary: rx,
                    secondary: Some(tx),
                    capacity: hist.network_recv_bytes_per_sec.capacity(),
                    max_value: max_bps,
                    primary_color: p.chart_network_rx,
                    secondary_color: p.chart_network_tx,
                    grid_color: p.chart_grid,
                    border_color: p.chart_network_rx.alpha(0.35),
                    bg_color: p.input_bg,
                    stroke_width: 2.0,
                    show_grid: true,
                    dashed_grid,
                    radius: p.radius_control,
                })))
                .child(chart_axis_footer(&window_lbl, "0 Kbps", p)),
        )
        .child(section_heading("Network Adapters", p))
        .child(if net.interfaces.is_empty() {
            div()
                .p_4()
                .rounded(p.radius_control)
                .bg(p.card_surface())
                .border_1()
                .border_color(p.border_subtle)
                .text_size(px(12.0))
                .text_color(p.text_muted)
                .child("No active hardware network adapters detected.")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2p5()
                .children(net.interfaces.iter().map(|iface| {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(260.0))
                        .p_3()
                        .gap_2()
                        .rounded(p.radius_control)
                        .bg(p.card_surface())
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(iface.alias.clone()),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.0))
                                        .rounded(p.radius_badge)
                                        .bg(if iface.is_up {
                                            p.success_soft
                                        } else {
                                            p.elevated_bg
                                        })
                                        .text_size(px(10.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(if iface.is_up {
                                            p.success
                                        } else {
                                            p.text_muted
                                        })
                                        .child(if iface.is_up { "UP" } else { "DOWN" }),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(p.text_muted)
                                .child(iface.description.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .font_family(p.font_mono)
                                .text_size(px(11.5))
                                .child(
                                    div()
                                        .text_color(p.chart_network_rx)
                                        .child(format!("↓ {}", format_network_bps(iface.recv_bytes_per_sec))),
                                )
                                .child(
                                    div()
                                        .text_color(p.chart_network_tx)
                                        .child(format!("↑ {}", format_network_bps(iface.sent_bytes_per_sec))),
                                ),
                        )
                        .child(
                            div()
                                .pt_1()
                                .border_t_1()
                                .border_color(p.divider)
                                .flex()
                                .flex_row()
                                .justify_between()
                                .font_family(p.font_mono)
                                .text_size(px(10.5))
                                .text_color(p.text_muted)
                                .child(format!("Link: {}", format_link_speed(iface.link_speed_bps)))
                                .child(format!(
                                    "Σ {} / {}",
                                    format_bytes(iface.total_recv_bytes),
                                    format_bytes(iface.total_sent_bytes)
                                )),
                        )
                }))
                .into_any_element()
        })
}

fn render_gpu_detail(app: &RustMgrApp, p: &ThemePalette) -> impl IntoElement {
    let gpu = &app.snapshot.gpu;
    let hist = &app.snapshot.history;
    let dashed_grid = p.id.style == ThemeStyle::TaskManager;
    let window_lbl = history_window_label(hist.gpu_percent.capacity(), app.prefs.poll_interval_ms);

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(22.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child("GPU"),
                        )
                        .child(
                            div()
                                .font_family(p.font_mono)
                                .text_size(px(20.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(p.chart_gpu)
                                .child(format_percent(gpu.overall_percent)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_secondary)
                        .child(format!("{} hardware adapter(s)", gpu.adapters.len())),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(chart_axis_header("Overall GPU engine utilization (%)", "100%", p))
                .child(div().h(px(190.0)).w_full().child(area_chart(ChartConfig {
                    primary: hist.gpu_percent.to_vec(),
                    secondary: None,
                    capacity: hist.gpu_percent.capacity(),
                    max_value: 100.0,
                    primary_color: p.chart_gpu,
                    secondary_color: p.chart_gpu,
                    grid_color: p.chart_grid,
                    border_color: p.chart_gpu.alpha(0.35),
                    bg_color: p.input_bg,
                    stroke_width: 2.0,
                    show_grid: true,
                    dashed_grid,
                    radius: p.radius_control,
                })))
                .child(chart_axis_footer(&window_lbl, "0%", p)),
        )
        .child(if gpu.adapters.is_empty() {
            div()
                .p_4()
                .rounded(p.radius_control)
                .bg(p.card_surface())
                .border_1()
                .border_color(p.border_subtle)
                .text_size(px(12.0))
                .text_color(p.text_muted)
                .child("No DXGI hardware GPU adapters detected.")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .children(gpu.adapters.iter().enumerate().map(|(idx, ad)| {
                    let ded_frac = if ad.dedicated_vram_total_bytes > 0 {
                        (ad.dedicated_vram_used_bytes as f64 / ad.dedicated_vram_total_bytes as f64)
                            as f32
                    } else {
                        0.0
                    };
                    let shr_frac = if ad.shared_vram_total_bytes > 0 {
                        (ad.shared_vram_used_bytes as f64 / ad.shared_vram_total_bytes as f64)
                            as f32
                    } else {
                        0.0
                    };

                    div()
                        .flex()
                        .flex_col()
                        .p_3p5()
                        .gap_3()
                        .rounded(p.radius_control)
                        .bg(p.card_surface())
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_baseline()
                                        .gap_2()
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.0))
                                                .rounded(p.radius_badge)
                                                .bg(p.accent_soft)
                                                .font_family(p.font_mono)
                                                .text_size(px(10.5))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(p.accent)
                                                .child(format!("GPU {idx}")),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(14.0))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(p.text_primary)
                                                .child(ad.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(p.font_mono)
                                        .text_size(px(14.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(p.chart_gpu)
                                        .child(format_percent(ad.overall_percent)),
                                ),
                        )
                        .child(
                            // 5 engine bars
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_3()
                                .child(engine_meter("3D", ad.engine_3d_percent, p.chart_gpu, p))
                                .child(engine_meter("Copy", ad.engine_copy_percent, p.chart_cpu, p))
                                .child(engine_meter(
                                    "Video Decode",
                                    ad.engine_video_decode_percent,
                                    p.chart_disk,
                                    p,
                                ))
                                .child(engine_meter(
                                    "Video Encode",
                                    ad.engine_video_encode_percent,
                                    p.chart_network_tx,
                                    p,
                                ))
                                .child(engine_meter(
                                    "Compute",
                                    ad.engine_compute_percent,
                                    p.chart_memory,
                                    p,
                                )),
                        )
                        .child(
                            // Dedicated & Shared VRAM bars
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_3()
                                .child(vram_meter(
                                    "Dedicated GPU memory",
                                    ad.dedicated_vram_used_bytes,
                                    ad.dedicated_vram_total_bytes,
                                    ded_frac,
                                    p.chart_gpu,
                                    p,
                                ))
                                .child(vram_meter(
                                    "Shared GPU memory",
                                    ad.shared_vram_used_bytes,
                                    ad.shared_vram_total_bytes,
                                    shr_frac,
                                    p.chart_memory,
                                    p,
                                )),
                        )
                }))
                .into_any_element()
        })
}

fn chart_axis_header(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .justify_between()
        .text_size(px(11.0))
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(div().font_family(p.font_mono).child(right.to_string()))
}

fn chart_axis_footer(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .justify_between()
        .font_family(p.font_mono)
        .text_size(px(10.5))
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(right.to_string())
}

fn section_heading(title: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_muted)
        .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
        .child(title)
}

fn stat_card(
    label: &'static str,
    value: String,
    accent: Option<Hsla>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(166.0))
        .px_3()
        .py_2()
        .gap(px(2.0))
        .rounded(p.radius_control)
        .bg(p.card_surface())
        .border_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .text_size(px(10.5))
                .text_color(p.text_muted)
                .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                .child(label),
        )
        .child(
            div()
                .whitespace_nowrap()
                .font_family(p.font_mono)
                .text_size(px(13.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent.unwrap_or(p.text_primary))
                .child(value),
        )
}

fn progress_bar(frac: f32, color: Hsla, p: &ThemePalette) -> impl IntoElement {
    let clamped = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    div()
        .h(px(6.0))
        .w_full()
        .rounded_full()
        .bg(p.divider)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(clamped))
                .rounded_full()
                .bg(color),
        )
}

fn legend_dot(color: Hsla, text: String, p: &ThemePalette) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(div().size(px(8.0)).rounded_full().bg(color))
        .child(div().text_color(p.text_secondary).child(text))
}

fn engine_meter(
    label: &'static str,
    pct: f32,
    color: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .w(px(138.0))
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .text_size(px(11.0))
                .child(div().text_color(p.text_secondary).child(label))
                .child(
                    div()
                        .font_family(p.font_mono)
                        .text_color(p.text_primary)
                        .child(format_percent_int(pct)),
                ),
        )
        .child(progress_bar(pct / 100.0, color, p))
}

fn vram_meter(
    label: &'static str,
    used: u64,
    total: u64,
    frac: f32,
    color: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(220.0))
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .gap_2()
                .text_size(px(11.0))
                .child(div().text_color(p.text_secondary).child(label))
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_family(p.font_mono)
                        .text_color(p.text_primary)
                        .child(format!("{} / {}", format_bytes(used), format_bytes(total))),
                ),
        )
        .child(progress_bar(frac, color, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_window_label_scales_with_poll_interval() {
        assert_eq!(history_window_label(60, 500), "30 seconds");
        assert_eq!(history_window_label(60, 1000), "60 seconds");
        assert_eq!(history_window_label(60, 2000), "120 seconds");
        assert_eq!(history_window_label(1, 0), "1 second");
    }
}
