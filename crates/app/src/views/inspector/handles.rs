use std::ops::Range;

use gpui::{ClipboardItem, Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use sys_core::inspector::{HandleInfo, HandleScanResult};

use crate::app::{HandleTypeFilter, LoadState, RustMgrApp, ScrollTarget};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::format_count;
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::HANDLE_ROW_HEIGHT;
use super::common::*;

pub(super) fn render_handles_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let filter = app.inspector.handle_filter;

    match &app.inspector.handles {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-handles-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(scan) => {
            render_handles_loaded(app, scan, filter, p, cx).into_any_element()
        }
    }
}

pub(super) fn render_handles_loaded(
    app: &RustMgrApp,
    scan: &HandleScanResult,
    filter: HandleTypeFilter,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let tnum = tabular_font_features();

    let filters: [(HandleTypeFilter, &'static str, &'static str); 5] = [
        (HandleTypeFilter::All, "hf-all", s.insp_handles_filter_all),
        (
            HandleTypeFilter::File,
            "hf-file",
            s.insp_handles_filter_files,
        ),
        (HandleTypeFilter::Key, "hf-key", s.insp_handles_filter_keys),
        (
            HandleTypeFilter::Sync,
            "hf-sync",
            s.insp_handles_filter_sync,
        ),
        (
            HandleTypeFilter::Other,
            "hf-other",
            s.insp_handles_filter_other,
        ),
    ];

    let filtered_indices: Vec<usize> = scan
        .handles
        .iter()
        .enumerate()
        .filter(|(_, h)| matches_handle_filter(h, filter))
        .map(|(i, _)| i)
        .collect();
    let shown_count = filtered_indices.len();

    let header = v_flex()
        .flex_shrink_0()
        .pl_3()
        .pr_4()
        .pt_3()
        .pb_2()
        .gap_2()
        .child(
            h_flex().w_full().items_center().justify_between().child(
                div()
                    .font_features(tnum.clone())
                    .text_size(TypeScale::body_sm())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.text_secondary)
                    .child(format!(
                        "{} / {} {}",
                        format_count(shown_count as u64),
                        format_count(scan.total_handles as u64),
                        s.handles_word
                    )),
            ),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .children(filters.into_iter().map(|(f, id, label)| {
                    let active = f == filter;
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
                        .bg(if active { p.accent_soft } else { p.surface_bg })
                        .border_1()
                        .border_color(if active {
                            p.accent_border
                        } else {
                            p.border_subtle
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector.handle_filter = f;
                            this.reset_scroll_to_top(ScrollTarget::InspectorList);
                            cx.notify();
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
                                .text_color(if active { p.accent } else { p.text_muted })
                                .child(ellipsis_text(label)),
                        )
                })),
        )
        .when(scan.access_denied, |el| {
            el.child(access_denied_notice(
                "insp-handles-dup-uac",
                s.insp_handles_access_denied,
                app,
                p,
                cx,
            ))
        })
        .when(scan.timed_out_count > 0, |el| {
            el.child(muted_notice(
                format!("{} {}", scan.timed_out_count, s.insp_handles_timed_out),
                p,
            ))
        })
        .when(scan.truncated, |el| {
            el.child(muted_notice(
                format!(
                    "{}: {} / {}",
                    s.insp_handles_truncated,
                    format_count(scan.handles.len() as u64),
                    format_count(scan.total_handles as u64)
                ),
                p,
            ))
        });

    let body = if shown_count == 0 {
        inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_handles_empty, p)))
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
                    "insp-handles-list",
                    shown_count,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let pal = this.palette.clone();
                        let s = tr(this.prefs.language);
                        let tnum = tabular_font_features();
                        let LoadState::Loaded(ref scan) = this.inspector.handles else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|row_idx| {
                                let &handle_idx = filtered_indices.get(row_idx)?;
                                let h = scan.handles.get(handle_idx)?;
                                let (ty_fg, ty_bg) = match h.object_type.as_str() {
                                    "File" => (pal.accent, pal.accent_soft),
                                    "Key" => (pal.warning, pal.warning_soft),
                                    "Mutant" | "Event" | "Semaphore" | "Section" => {
                                        (pal.eco, pal.eco_soft)
                                    }
                                    _ => (pal.text_secondary, pal.elevated_bg),
                                };
                                let name_opt = h.name.clone();
                                let display_name = if h.timed_out {
                                    format!("<{}>", s.insp_handles_timed_out)
                                } else {
                                    h.name
                                        .clone()
                                        .unwrap_or_else(|| s.insp_handles_unnamed.to_string())
                                };
                                let has_real_name = name_opt.is_some();

                                Some(
                                    div()
                                        .w_full()
                                        .h(px(HANDLE_ROW_HEIGHT))
                                        .pl_3()
                                        .pr_4()
                                        .pb_1()
                                        .child(
                                            v_flex()
                                                .size_full()
                                                .min_w_0()
                                                .justify_between()
                                                .px_3()
                                                .py_1()
                                                .rounded(pal.radius_control)
                                                .bg(pal.surface_bg)
                                                .border_1()
                                                .border_color(pal.border_subtle)
                                                .overflow_hidden()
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
                                                                            pal.text_secondary,
                                                                        )
                                                                        .child(format!(
                                                                            "0x{:04X}",
                                                                            h.handle_value
                                                                        )),
                                                                )
                                                                .child(badge_pill_truncating(
                                                                    h.object_type.clone(),
                                                                    ty_fg,
                                                                    ty_bg,
                                                                    &pal,
                                                                )),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .flex_shrink_0()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .font_family(pal.font_mono)
                                                                        .font_features(tnum.clone())
                                                                        .text_size(
                                                                            TypeScale::caption(),
                                                                        )
                                                                        .text_color(pal.text_muted)
                                                                        .child(format!(
                                                                            "0x{:06X}",
                                                                            h.granted_access
                                                                        )),
                                                                )
                                                                .when_some(name_opt, |el, n| {
                                                                    el.child(
                                                                        icon_btn(
                                                                            (
                                                                                "hdl-copy",
                                                                                handle_idx,
                                                                            ),
                                                                            Icon::new(
                                                                                IconName::Copy,
                                                                            ),
                                                                            ICON_BTN_COMPACT,
                                                                            false,
                                                                            false,
                                                                            Some(
                                                                                s.insp_copy_handle_name,
                                                                            ),
                                                                            &pal,
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(
                                                                                        n.clone(),
                                                                                    ),
                                                                                );
                                                                                this.notify_info(
                                                                                    tr(this
                                                                                        .prefs
                                                                                        .language)
                                                                                        .notif_copied_value,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .font_family(pal.font_mono)
                                                        .text_size(TypeScale::body_sm())
                                                        .text_color(if has_real_name {
                                                            pal.text_primary
                                                        } else {
                                                            pal.text_muted
                                                        })
                                                        .child(ellipsis_text(display_name)),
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

pub(crate) fn matches_handle_filter(h: &HandleInfo, filter: HandleTypeFilter) -> bool {
    match filter {
        HandleTypeFilter::All => true,
        HandleTypeFilter::File => h.object_type == "File",
        HandleTypeFilter::Key => h.object_type == "Key",
        HandleTypeFilter::Sync => matches!(
            h.object_type.as_str(),
            "Event" | "Mutant" | "Semaphore" | "Section" | "Timer" | "WaitCompletionPacket"
        ),
        HandleTypeFilter::Other => !matches!(
            h.object_type.as_str(),
            "File"
                | "Key"
                | "Event"
                | "Mutant"
                | "Semaphore"
                | "Section"
                | "Timer"
                | "WaitCompletionPacket"
        ),
    }
}
