use std::ops::Range;

use gpui::{ClipboardItem, Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use sys_core::inspector::TcpState;

use crate::app::{LoadState, RustMgrApp, ScrollTarget};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::NETWORK_ROW_HEIGHT;
use super::common::*;

pub(super) fn render_network_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.sockets {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-network-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(sockets) => {
            if sockets.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_network_empty, p)),
                )
                .into_any_element();
            }

            let total = sockets.len();

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .pl_3()
                        .pr_4()
                        .pt_3()
                        .pb_2()
                        .font_features(tnum.clone())
                        .text_size(TypeScale::body_sm())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(format!("{total} TCP/UDP")),
                )
                .child(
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
                                "insp-network-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let s = tr(this.prefs.language);
                                    let tnum = tabular_font_features();
                                    let LoadState::Loaded(ref list) = this.inspector.sockets else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let sock = list.get(idx)?;
                                            let local = sock.local_endpoint();
                                            let remote = sock.remote_endpoint();
                                            let line = format!("{local}  →  {remote}");
                                            let copy_val = line.clone();
                                            let state_badge = sock.state.map(|st| {
                                                let (fg, bg) = match st {
                                                    TcpState::Listen => (pal.success, pal.eco_soft),
                                                    TcpState::Established => {
                                                        (pal.accent, pal.accent_soft)
                                                    }
                                                    TcpState::TimeWait | TcpState::CloseWait => {
                                                        (pal.warning, pal.warning_soft)
                                                    }
                                                    _ => (pal.text_secondary, pal.elevated_bg),
                                                };
                                                (st.as_str(), fg, bg)
                                            });

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(NETWORK_ROW_HEIGHT))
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
                                                                            .child(badge_pill(
                                                                                sock.protocol
                                                                                    .as_str(),
                                                                                pal.text_primary,
                                                                                pal.elevated_bg,
                                                                                &pal,
                                                                            ))
                                                                            .when_some(
                                                                                state_badge,
                                                                                |el,
                                                                                 (lbl, fg, bg)| {
                                                                                    el.child(
                                                                                        badge_pill(
                                                                                            lbl,
                                                                                            fg,
                                                                                            bg,
                                                                                            &pal,
                                                                                        ),
                                                                                    )
                                                                                },
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        icon_btn(
                                                                            ("sock-copy", idx),
                                                                            Icon::new(
                                                                                IconName::Copy,
                                                                            ),
                                                                            ICON_BTN_COMPACT,
                                                                            false,
                                                                            false,
                                                                            Some(
                                                                                s.insp_copy_endpoint,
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
                                                                                        copy_val
                                                                                            .clone(),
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
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .font_features(tnum.clone())
                                                                    .text_size(TypeScale::body_sm())
                                                                    .text_color(pal.text_primary)
                                                                    .child(ellipsis_text(line)),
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
                        .child(Scrollbar::vertical(&app.inspector_list_scroll_handle)),
                )
                .into_any_element()
        }
    }
}
