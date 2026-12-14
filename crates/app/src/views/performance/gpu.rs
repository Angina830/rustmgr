use std::sync::Arc;

use gpui::{Context, IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::{h_flex, v_flex};
use sys_core::telemetry::DEFAULT_HISTORY_CAPACITY;

use crate::app::{PerfResource, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::charts::{ChartConfig, ChartValueFormatter, area_chart};
use crate::components::ellipsis::ellipsis_text;
use crate::format::format_percent;
use crate::i18n::tr;
use crate::theme::{ThemePalette, ThemeStyle, TypeScale};

use super::widgets::*;
use super::*;

pub(super) fn render_gpu_detail(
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
        .gap_4()
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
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
                                        .child(heading),
                                )
                                .child(
                                    div()
                                        .font_features(tabular_font_features())
                                        .text_size(TypeScale::display())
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
                                .text_size(TypeScale::body())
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
                                    .text_size(TypeScale::body_sm())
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
                .gap_1()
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
