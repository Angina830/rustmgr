//! Compact Performance split pane rendered beside the `Processes` table when Split View
//! is enabled and the viewport is wide enough (`>= 1100 px`).

use gpui::{Context, Hsla, IntoElement, div, prelude::*, px};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, h_flex, v_flex};

use crate::app::{ActiveTab, PerfResource, RustMgrApp, ScrollTarget};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_network_bps, format_percent_int};
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::cpu::render_cpu_detail;
use super::disk::render_disk_detail;
use super::format_disk_title;
use super::gpu::render_gpu_detail;
use super::memory::render_memory_detail;
use super::network::render_network_detail;

/// Minimum window viewport width (logical px) required for Split View (`Processes` + `Performance`).
pub const SPLIT_VIEW_MIN_VIEWPORT_W: f32 = 1100.0;
/// Minimum Split View right-hand Performance pane width (logical px).
pub const SPLIT_PANE_MIN_W: f32 = 300.0;
/// Maximum Split View right-hand Performance pane width (logical px).
pub const SPLIT_PANE_MAX_W: f32 = 760.0;
/// Minimum remaining left-hand Processes table width (logical px) when Split View is open.
pub const SPLIT_LEFT_MIN_W: f32 = 380.0;
/// Width of the vertical drag-resize sash between Processes and Performance Split View (logical px).
pub const SPLIT_SASH_W: f32 = 6.0;
/// Default additional viewport width (logical px) added when auto-expanding a window for Split View.
pub const SPLIT_DEFAULT_EXPAND_W: f32 = 420.0;

/// Returns whether the window viewport is wide enough to display Split View comfortably.
#[must_use]
pub fn split_view_fits(viewport_w: f32) -> bool {
    viewport_w >= SPLIT_VIEW_MIN_VIEWPORT_W
}

/// Computes `(left_processes_width, right_performance_width)` for Split View from available
/// workspace width (viewport minus sidebar and sash), honoring an optional custom right-pane width.
#[must_use]
pub fn split_pane_widths_with_custom(avail_width: f32, custom_right_w: Option<f32>) -> (f32, f32) {
    let max_right = (avail_width - SPLIT_LEFT_MIN_W).clamp(SPLIT_PANE_MIN_W, SPLIT_PANE_MAX_W);
    let right_w = match custom_right_w {
        Some(w) => w.clamp(SPLIT_PANE_MIN_W, max_right).floor(),
        None => (avail_width * 0.42)
            .clamp(360.0, max_right.min(540.0))
            .floor(),
    };
    let left_w = (avail_width - right_w).max(320.0);
    (left_w, right_w)
}

/// Computes `(left_processes_width, right_performance_width)` for Split View from available
/// workspace width (viewport minus sidebar).
#[allow(dead_code)]
#[must_use]
pub fn split_pane_widths(avail_width: f32) -> (f32, f32) {
    split_pane_widths_with_custom(avail_width, None)
}

/// Computes the target viewport width when auto-expanding a window for Split View,
/// clamped to display bounds and available right-edge screen room, or `None` if no
/// expansion is needed or the display cannot fit [`SPLIT_VIEW_MIN_VIEWPORT_W`].
#[must_use]
pub fn split_view_expand_target_width(
    current_viewport_w: f32,
    custom_right_w: Option<f32>,
    display_width: Option<f32>,
    available_right_edge_w: Option<f32>,
) -> Option<f32> {
    let desired_add = custom_right_w
        .map(|w| w.clamp(SPLIT_PANE_MIN_W, SPLIT_PANE_MAX_W))
        .unwrap_or(SPLIT_DEFAULT_EXPAND_W);
    let desired_w = (current_viewport_w + desired_add).max(SPLIT_VIEW_MIN_VIEWPORT_W);
    if let Some(disp_w) = display_width {
        if disp_w < SPLIT_VIEW_MIN_VIEWPORT_W {
            return None;
        }
        let max_on_display = (disp_w - 32.0).max(SPLIT_VIEW_MIN_VIEWPORT_W);
        let right_cap = available_right_edge_w
            .map(|r| (r - 16.0).max(SPLIT_VIEW_MIN_VIEWPORT_W))
            .unwrap_or(max_on_display);
        let cap = max_on_display.min(right_cap).max(SPLIT_VIEW_MIN_VIEWPORT_W);
        let target = desired_w.min(cap).round();
        if current_viewport_w + 1.0 < target {
            Some(target)
        } else {
            None
        }
    } else {
        let target = desired_w.round();
        if current_viewport_w + 1.0 < target {
            Some(target)
        } else {
            None
        }
    }
}

struct SplitPill {
    id: (&'static str, u64),
    resource: PerfResource,
    active: bool,
    label: String,
    value: String,
    color: Hsla,
}

fn split_resource_pill(
    pill: SplitPill,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let SplitPill {
        id,
        resource,
        active,
        label,
        value,
        color,
    } = pill;
    h_flex()
        .id(id)
        .h(px(24.0))
        .px_2()
        .gap_1()
        .items_center()
        .rounded(p.radius_control)
        .bg(if active { p.accent_soft } else { p.surface_bg })
        .border_1()
        .border_color(if active {
            p.accent_border
        } else {
            p.border_subtle
        })
        .cursor_pointer()
        .hover(|st| if active { st } else { st.bg(p.row_hover_bg) })
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.perf_resource != resource {
                this.perf_resource = resource.clone();
                this.reset_scroll_to_top(ScrollTarget::PerfDetail);
                cx.notify();
            }
        }))
        .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(color))
        .child(
            div()
                .max_w(px(116.0))
                .min_w_0()
                .overflow_hidden()
                .text_size(TypeScale::body_sm())
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active {
                    p.text_primary
                } else {
                    p.text_secondary
                })
                .child(ellipsis_text(label)),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_features(tabular_font_features())
                .text_size(TypeScale::body_sm())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if active { color } else { p.text_muted })
                .child(value),
        )
}

/// Renders the compact Performance side-pane inside Split View (`Processes` + `Performance`).
pub fn render_performance_split_pane(
    app: &RustMgrApp,
    pane_w: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let snap = &app.snapshot;
    let resource = app.perf_resource.clone();
    let res_key = resource.anim_key();
    let detail_w = (pane_w - 32.0).max(240.0);

    let mut chips: Vec<gpui::AnyElement> = Vec::new();
    let mut push_pill = |pill: SplitPill| {
        chips.push(split_resource_pill(pill, p, cx).into_any_element());
    };
    push_pill(SplitPill {
        id: ("split-res-cpu", 0),
        resource: PerfResource::Cpu,
        active: resource == PerfResource::Cpu,
        label: s.cpu_short.to_string(),
        value: format_percent_int(snap.cpu.total_percent),
        color: p.chart_cpu,
    });
    push_pill(SplitPill {
        id: ("split-res-mem", 0),
        resource: PerfResource::Memory,
        active: resource == PerfResource::Memory,
        label: s.ram_short.to_string(),
        value: format_percent_int(snap.memory.usage_percent),
        color: p.chart_memory,
    });

    if snap.disk.disks.is_empty() {
        let res = PerfResource::Disk(String::new());
        let active = matches!(resource, PerfResource::Disk(_));
        push_pill(SplitPill {
            id: ("split-res-disk", 0),
            resource: res,
            active,
            label: s.perf_disk.to_string(),
            value: format_percent_int(snap.disk.total_active_percent),
            color: p.chart_disk,
        });
    } else {
        for (idx, d) in snap.disk.disks.iter().enumerate() {
            let res = PerfResource::Disk(d.name.clone());
            let active = resource == res;
            push_pill(SplitPill {
                id: ("split-res-disk", idx as u64 + 1),
                resource: res,
                active,
                label: format_disk_title(&d.name, s.perf_disk),
                value: format_percent_int(d.active_percent),
                color: p.chart_disk,
            });
        }
    }

    let adapters: Vec<_> = {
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
    if adapters.is_empty() {
        let total = snap
            .network
            .total_recv_bytes_per_sec
            .saturating_add(snap.network.total_sent_bytes_per_sec);
        let res = PerfResource::Network(0);
        let active = matches!(resource, PerfResource::Network(_));
        push_pill(SplitPill {
            id: ("split-res-net", 0),
            resource: res,
            active,
            label: s.perf_network.to_string(),
            value: format_network_bps(total),
            color: p.chart_network_rx,
        });
    } else {
        for ad in adapters {
            let res = PerfResource::Network(ad.interface_luid);
            let active = resource == res;
            let title = if ad.alias.is_empty() {
                ad.description.clone()
            } else {
                ad.alias.clone()
            };
            let total = ad.recv_bytes_per_sec.saturating_add(ad.sent_bytes_per_sec);
            push_pill(SplitPill {
                id: ("split-res-net", ad.interface_luid),
                resource: res,
                active,
                label: title,
                value: format_network_bps(total),
                color: p.chart_network_rx,
            });
        }
    }

    if snap.gpu.adapters.is_empty() {
        let res = PerfResource::Gpu(0);
        let active = matches!(resource, PerfResource::Gpu(_));
        push_pill(SplitPill {
            id: ("split-res-gpu", 0),
            resource: res,
            active,
            label: s.perf_gpu.to_string(),
            value: format_percent_int(snap.gpu.overall_percent),
            color: p.chart_gpu,
        });
    } else {
        for (idx, ad) in snap.gpu.adapters.iter().enumerate() {
            let res = PerfResource::Gpu(idx);
            let active = resource == res;
            push_pill(SplitPill {
                id: ("split-res-gpu", idx as u64 + 1),
                resource: res,
                active,
                label: format!("{} {idx}", s.perf_gpu),
                value: format_percent_int(ad.overall_percent),
                color: p.chart_gpu,
            });
        }
    }

    v_flex()
        .id("performance-split-pane")
        .w(px(pane_w))
        .flex_shrink_0()
        .h_full()
        .bg(p.sidebar_bg.alpha(0.55))
        .border_l_1()
        .border_color(p.border_subtle)
        .overflow_hidden()
        // Compact header
        .child(
            h_flex()
                .h(px(40.0))
                .flex_shrink_0()
                .px_3()
                .items_center()
                .justify_between()
                .gap_2()
                .bg(p.header_bg)
                .border_b_1()
                .border_color(p.border_subtle)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            Icon::new(AppIcon::Activity)
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(TypeScale::body_lg())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(ellipsis_text(s.tab_performance)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .child(
                            icon_btn(
                                "split-perf-open-full",
                                Icon::new(AppIcon::Maximize2),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.split_view_open_perf_tip),
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_active_tab(ActiveTab::Performance, cx);
                            })),
                        )
                        .child(
                            icon_btn(
                                "split-perf-close",
                                Icon::new(IconName::Close),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.split_view_close_tip),
                                p,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.set_split_view(false, window, cx);
                                },
                            )),
                        ),
                ),
        )
        // Compact resource switcher strip
        .child(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .flex_wrap()
                .px_3()
                .py_2()
                .gap_1()
                .bg(p.header_bg.alpha(0.65))
                .border_b_1()
                .border_color(p.border_subtle)
                .children(chips),
        )
        // Scrollable detail body reusing Performance subsystem detail panels
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::PerfDetail, ev, window, cx);
                }))
                .child(
                    div()
                        .id(("perf-split-detail-scroll", res_key))
                        .size_full()
                        .overflow_y_scroll()
                        .map(|mut el| {
                            el.style().restrict_scroll_to_axis = Some(true);
                            el
                        })
                        .track_scroll(&app.perf_detail_scroll_handle)
                        .child(
                            div().w_full().px_4().py_3().child(match &resource {
                                PerfResource::Cpu => {
                                    render_cpu_detail(app, detail_w, p, cx).into_any_element()
                                }
                                PerfResource::Memory => {
                                    render_memory_detail(app, detail_w, p, cx).into_any_element()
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
                                    render_gpu_detail(app, *idx, detail_w, p, cx).into_any_element()
                                }
                            }),
                        ),
                )
                .child(Scrollbar::vertical(&app.perf_detail_scroll_handle)),
        )
}
