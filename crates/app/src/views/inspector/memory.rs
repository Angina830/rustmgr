use std::ops::Range;

use gpui::{ClipboardItem, Context, Hsla, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::scroll::Scrollbar;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};
use sys_core::inspector::{MemoryMapResult, MemoryRegionInfo, MemoryRegionState, MemoryRegionType};

use crate::app::{LoadState, MemoryRegionFilter, RustMgrApp, ScrollTarget};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_bytes, format_count};
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::MEMORY_ROW_HEIGHT;
use super::common::*;

pub(super) fn render_memory_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    match &app.inspector.memory_map {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-memory-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(map) => render_memory_loaded(app, map, p, cx).into_any_element(),
    }
}

pub(super) fn render_memory_loaded(
    app: &RustMgrApp,
    map: &MemoryMapResult,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let tnum = tabular_font_features();
    let filter = app.inspector.memory_filter;
    let has_alerts = map.rwx_count > 0 || map.unbacked_exec_count > 0;

    let filters = [
        (MemoryRegionFilter::All, "mf-all", s.insp_mem_filter_all),
        (
            MemoryRegionFilter::Alerts,
            "mf-alerts",
            s.insp_mem_filter_alerts,
        ),
        (
            MemoryRegionFilter::Image,
            "mf-image",
            s.insp_mem_filter_image,
        ),
        (
            MemoryRegionFilter::Private,
            "mf-private",
            s.insp_mem_filter_private,
        ),
        (
            MemoryRegionFilter::Mapped,
            "mf-mapped",
            s.insp_mem_filter_mapped,
        ),
    ];

    let filtered_indices: Vec<usize> = map
        .regions
        .iter()
        .enumerate()
        .filter(|(_, r)| matches_memory_filter(r, filter))
        .map(|(i, _)| i)
        .collect();
    let shown_count = filtered_indices.len();

    let summary_chip = |label: &'static str, value: String, value_color: Hsla| {
        h_flex()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(p.radius_control)
            .bg(p.surface_bg)
            .border_1()
            .border_color(p.border_subtle)
            .overflow_hidden()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(TypeScale::caption())
                    .text_color(p.text_muted)
                    .child(ellipsis_text(label)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_features(tnum.clone())
                    .text_size(TypeScale::caption())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(value_color)
                    .child(value),
            )
    };

    let header = v_flex()
        .flex_shrink_0()
        .pl_3()
        .pr_4()
        .pt_3()
        .pb_2()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .font_features(tnum.clone())
                        .text_size(TypeScale::body_sm())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(format!(
                            "{} / {} {}",
                            format_count(shown_count as u64),
                            format_count(map.regions.len() as u64),
                            s.insp_mem_regions_word
                        ))),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .when(map.rwx_count > 0, |el| {
                            el.child(badge_pill(
                                format!("{} {}", s.insp_mem_rwx_badge, map.rwx_count),
                                p.danger,
                                p.danger.alpha(0.16),
                                p,
                            ))
                        })
                        .when(map.unbacked_exec_count > 0, |el| {
                            el.child(badge_pill(
                                format!(
                                    "{} {}",
                                    s.insp_mem_unbacked_badge, map.unbacked_exec_count
                                ),
                                p.warning,
                                p.warning_soft,
                                p,
                            ))
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .grid()
                .grid_cols(2)
                .gap_1()
                .child(summary_chip(
                    s.insp_mem_committed,
                    format_bytes(map.total_committed_bytes),
                    p.text_primary,
                ))
                .child(summary_chip(
                    s.insp_mem_private,
                    format_bytes(map.total_private_bytes),
                    p.chart_memory,
                ))
                .child(summary_chip(
                    s.insp_mem_image,
                    format_bytes(map.total_image_bytes),
                    p.accent,
                ))
                .child(summary_chip(
                    s.insp_mem_mapped,
                    format_bytes(map.total_mapped_bytes),
                    p.eco,
                )),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .children(filters.into_iter().map(|(f, id, label)| {
                    let active = f == filter;
                    let alert_tint = f == MemoryRegionFilter::Alerts && has_alerts;
                    let (fg, bg, border) = if active {
                        if alert_tint {
                            (p.danger, p.danger.alpha(0.16), p.danger.alpha(0.45))
                        } else {
                            (p.accent, p.accent_soft, p.accent_border)
                        }
                    } else if alert_tint {
                        (p.warning, p.warning_soft.alpha(0.65), p.warning.alpha(0.3))
                    } else {
                        (p.text_muted, p.surface_bg, p.border_subtle)
                    };
                    div()
                        .id(id)
                        .flex_1()
                        .min_w_0()
                        .h(px(22.0))
                        .px_1()
                        .rounded(p.radius_control)
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_memory_filter(f, cx);
                        }))
                        .child(
                            div()
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(TypeScale::caption())
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(fg)
                                .child(ellipsis_text(label)),
                        )
                })),
        )
        .when(map.truncated, |el| {
            el.child(muted_notice(
                format!(
                    "{}: {}",
                    s.insp_mem_truncated,
                    format_count(map.regions.len() as u64)
                ),
                p,
            ))
        });

    let body = if shown_count == 0 {
        inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_mem_empty, p)))
            .into_any_element()
    } else {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
            }))
            .child(
                uniform_list(
                    "insp-memory-list",
                    shown_count,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let pal = this.palette.clone();
                        let s = tr(this.prefs.language);
                        let tnum = tabular_font_features();
                        let LoadState::Loaded(ref map) = this.inspector.memory_map else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|row_idx| {
                                let &region_idx = filtered_indices.get(row_idx)?;
                                let r = map.regions.get(region_idx)?;
                                let (type_lbl, type_fg, type_bg) = match r.region_type {
                                    MemoryRegionType::Image => {
                                        (s.insp_mem_image, pal.accent, pal.accent_soft)
                                    }
                                    MemoryRegionType::Private => {
                                        (s.insp_mem_private, pal.chart_memory, pal.elevated_bg)
                                    }
                                    MemoryRegionType::Mapped => {
                                        (s.insp_mem_mapped, pal.eco, pal.eco_soft)
                                    }
                                    MemoryRegionType::Unknown => {
                                        ("—", pal.text_muted, pal.elevated_bg)
                                    }
                                };
                                let (prot_fg, prot_bg) = if r.is_rwx {
                                    (pal.danger, pal.danger.alpha(0.18))
                                } else if r.is_unbacked_exec {
                                    (pal.warning, pal.warning_soft)
                                } else {
                                    (pal.text_secondary, pal.elevated_bg)
                                };
                                let row_border = if r.is_rwx {
                                    pal.danger.alpha(0.45)
                                } else if r.is_unbacked_exec {
                                    pal.warning.alpha(0.42)
                                } else {
                                    pal.border_subtle
                                };
                                let state_tag = match r.state {
                                    MemoryRegionState::Commit => "Commit",
                                    MemoryRegionState::Reserve => "Reserve",
                                    MemoryRegionState::Free => "Free",
                                };
                                let subtitle = r.mapped_file.clone().unwrap_or_else(|| {
                                    format!(
                                        "{state_tag} · alloc 0x{:016X}",
                                        r.allocation_base
                                    )
                                });
                                let has_mapped_file = r.mapped_file.is_some();
                                let copy_payload = match r.mapped_file.as_deref() {
                                    Some(path) => format!(
                                        "0x{:016X} ({}, {}) {}",
                                        r.base_address,
                                        format_bytes(r.size),
                                        r.protect_label,
                                        path
                                    ),
                                    None => format!(
                                        "0x{:016X} ({}, {}, {})",
                                        r.base_address,
                                        format_bytes(r.size),
                                        type_lbl,
                                        r.protect_label
                                    ),
                                };
                                let copy_tip = s.insp_mem_copy_tip;

                                Some(
                                    div()
                                        .w_full()
                                        .h(px(MEMORY_ROW_HEIGHT))
                                        .pl_3()
                                        .pr_4()
                                        .pb_1()
                                        .child(
                                            v_flex()
                                                .id(("mem-row", region_idx))
                                                .size_full()
                                                .min_w_0()
                                                .justify_between()
                                                .px_3()
                                                .py_1()
                                                .rounded(pal.radius_control)
                                                .bg(pal.surface_bg)
                                                .border_1()
                                                .border_color(row_border)
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .hover(|st| st.bg(pal.row_hover_bg))
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(copy_tip).build(window, cx)
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_payload.clone(),
                                                            ),
                                                        );
                                                        this.notify_info(
                                                            tr(this.prefs.language)
                                                                .notif_copied_value,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_1()
                                                        .child(
                                                            h_flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .font_family(pal.font_mono)
                                                                        .font_features(tnum.clone())
                                                                        .text_size(
                                                                            TypeScale::body_sm(),
                                                                        )
                                                                        .font_weight(
                                                                            gpui::FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(
                                                                            pal.text_primary,
                                                                        )
                                                                        .child(format!(
                                                                            "0x{:016X}",
                                                                            r.base_address
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .overflow_hidden()
                                                                        .font_features(tnum.clone())
                                                                        .text_size(
                                                                            TypeScale::caption(),
                                                                        )
                                                                        .text_color(pal.text_muted)
                                                                        .child(ellipsis_text(
                                                                            format_bytes(r.size),
                                                                        )),
                                                                ),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .flex_shrink_0()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(badge_pill(
                                                                    type_lbl, type_fg, type_bg,
                                                                    &pal,
                                                                ))
                                                                .child(badge_pill_truncating(
                                                                    r.protect_label.clone(),
                                                                    prot_fg,
                                                                    prot_bg,
                                                                    &pal,
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .min_w_0()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .font_family(pal.font_mono)
                                                                .text_size(TypeScale::caption())
                                                                .text_color(if has_mapped_file {
                                                                    pal.text_secondary
                                                                } else {
                                                                    pal.text_muted
                                                                })
                                                                .child(ellipsis_text(subtitle)),
                                                        )
                                                        .when(r.is_rwx || r.is_unbacked_exec, |el| {
                                                            el.child(badge_pill(
                                                                if r.is_rwx {
                                                                    s.insp_mem_rwx_badge
                                                                } else {
                                                                    s.insp_mem_unbacked_badge
                                                                },
                                                                if r.is_rwx {
                                                                    pal.danger
                                                                } else {
                                                                    pal.warning
                                                                },
                                                                if r.is_rwx {
                                                                    pal.danger.alpha(0.16)
                                                                } else {
                                                                    pal.warning_soft
                                                                },
                                                                &pal,
                                                            ))
                                                        }),
                                                ),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .collect::<Vec<gpui::AnyElement>>()
                    }),
                )
                .size_full()
                .track_scroll(app.inspector_list_scroll_handle.clone()),
            )
            .child(Scrollbar::vertical(&app.inspector_list_scroll_handle))
            .into_any_element()
    };

    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .child(header)
        .child(body)
}

pub(crate) fn matches_memory_filter(r: &MemoryRegionInfo, filter: MemoryRegionFilter) -> bool {
    match filter {
        MemoryRegionFilter::All => true,
        MemoryRegionFilter::Alerts => r.is_rwx || r.is_unbacked_exec,
        MemoryRegionFilter::Image => r.region_type == MemoryRegionType::Image,
        MemoryRegionFilter::Private => r.region_type == MemoryRegionType::Private,
        MemoryRegionFilter::Mapped => r.region_type == MemoryRegionType::Mapped,
    }
}
