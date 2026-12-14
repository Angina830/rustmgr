use std::ops::Range;

use gpui::{ClipboardItem, Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::button::Button;
use gpui_component::scroll::Scrollbar;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::inspector::SignatureStatus;

use crate::app::{LoadState, RustMgrApp, ScrollTarget};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::format_bytes;
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::MODULE_ROW_HEIGHT;
use super::common::*;

pub(super) fn render_modules_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.modules {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-modules-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(modules) => {
            if modules.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_modules_empty, p)),
                )
                .into_any_element();
            }

            let total = modules.len();
            let verified_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Verified { .. }))
                .count();
            let unsigned_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Unsigned))
                .count();
            let pending_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Pending))
                .count();
            let verifying = app.inspector.modules_sig_verifying;

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .pl_3()
                        .pr_4()
                        .pt_3()
                        .pb_2()
                        .gap_1()
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_features(tnum.clone())
                                        .text_size(TypeScale::body_sm())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_secondary)
                                        .child(format!("{total} {}", s.insp_modules_word)),
                                )
                                .when(pending_cnt > 0 || verifying, |el| {
                                    el.child(
                                        Button::new("insp-verify-sigs-btn")
                                            .outline()
                                            .xsmall()
                                            .disabled(verifying)
                                            .icon(Icon::new(AppIcon::ShieldCheck))
                                            .label(if verifying {
                                                s.insp_sig_checking
                                            } else {
                                                s.insp_verify_sigs_btn
                                            })
                                            .tooltip(s.insp_verify_sigs_tip)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.verify_inspector_module_signatures(cx);
                                            })),
                                    )
                                }),
                        )
                        .when(verified_cnt > 0 || unsigned_cnt > 0 || verifying, |el| {
                            el.child(
                                h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .when(verified_cnt > 0, |row| {
                                        row.child(badge_pill(
                                            format!("{verified_cnt} {}", s.insp_sig_verified),
                                            p.success,
                                            p.eco_soft,
                                            p,
                                        ))
                                    })
                                    .when(unsigned_cnt > 0, |row| {
                                        row.child(badge_pill(
                                            format!("{unsigned_cnt} {}", s.insp_sig_unsigned),
                                            p.warning,
                                            p.warning_soft,
                                            p,
                                        ))
                                    })
                                    .when(verifying, |row| {
                                        row.child(badge_pill(
                                            s.insp_sig_checking,
                                            p.accent,
                                            p.accent_soft,
                                            p,
                                        ))
                                    }),
                            )
                        }),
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
                                "insp-modules-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let lang = this.prefs.language;
                                    let s = tr(lang);
                                    let tnum = tabular_font_features();
                                    let verifying = this.inspector.modules_sig_verifying;
                                    let LoadState::Loaded(ref list) = this.inspector.modules else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let m = list.get(idx)?;
                                            let path_str = m.path.display().to_string();
                                            let path_copy = path_str.clone();
                                            let path_open = m.path.clone();
                                            let mod_name_open = m.name.clone();
                                            let (sig_label, sig_fg, sig_bg, signer_detail) =
                                                match &m.signature {
                                                    SignatureStatus::Verified {
                                                        signer,
                                                        catalog_signed,
                                                    } => {
                                                        let tag = if *catalog_signed {
                                                            format!(
                                                                "{} ({})",
                                                                s.insp_sig_verified,
                                                                s.insp_sig_catalog
                                                            )
                                                        } else {
                                                            s.insp_sig_verified.to_string()
                                                        };
                                                        (
                                                            tag,
                                                            pal.success,
                                                            pal.eco_soft,
                                                            signer.clone(),
                                                        )
                                                    }
                                                    SignatureStatus::Unsigned => (
                                                        s.insp_sig_unsigned.to_string(),
                                                        pal.warning,
                                                        pal.warning_soft,
                                                        None,
                                                    ),
                                                    SignatureStatus::Untrusted { reason } => (
                                                        s.insp_sig_untrusted.to_string(),
                                                        pal.danger,
                                                        pal.danger.alpha(0.15),
                                                        Some(reason.clone()),
                                                    ),
                                                    SignatureStatus::Pending => (
                                                        if verifying {
                                                            s.insp_sig_checking.to_string()
                                                        } else {
                                                            s.insp_sig_unverified.to_string()
                                                        },
                                                        pal.text_muted,
                                                        pal.elevated_bg,
                                                        None,
                                                    ),
                                                    SignatureStatus::Error(err) => (
                                                        s.insp_sig_error.to_string(),
                                                        pal.text_muted,
                                                        pal.elevated_bg,
                                                        Some(err.clone()),
                                                    ),
                                                };

                                            let meta_line = if let Some(signer) = signer_detail {
                                                format!(
                                                    "0x{:X} · {} · {signer}",
                                                    m.base_address,
                                                    format_bytes(m.size_bytes)
                                                )
                                            } else {
                                                format!(
                                                    "0x{:X} · {}",
                                                    m.base_address,
                                                    format_bytes(m.size_bytes)
                                                )
                                            };

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(MODULE_ROW_HEIGHT))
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
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .overflow_hidden()
                                                                            .text_size(
                                                                                TypeScale::body(),
                                                                            )
                                                                            .font_weight(
                                                                                gpui::FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                pal.text_primary,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                m.name.clone(),
                                                                            )),
                                                                    )
                                                                    .child(badge_pill(
                                                                        sig_label,
                                                                        sig_fg,
                                                                        sig_bg,
                                                                        &pal,
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .font_features(tnum.clone())
                                                                    .text_size(TypeScale::body_sm())
                                                                    .text_color(pal.text_secondary)
                                                                    .child(ellipsis_text(
                                                                        meta_line,
                                                                    )),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .w_full()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_1()
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .overflow_hidden()
                                                                            .font_family(
                                                                                pal.font_mono,
                                                                            )
                                                                            .text_size(
                                                                                TypeScale::caption(),
                                                                            )
                                                                            .text_color(
                                                                                pal.text_muted,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                path_str,
                                                                            )),
                                                                    )
                                                                    .child(
                                                                        h_flex()
                                                                            .flex_shrink_0()
                                                                            .items_center()
                                                                            .gap_1()
                                                                            .child(
                                                                                icon_btn(
                                                                                    (
                                                                                        "mod-copy",
                                                                                        idx,
                                                                                    ),
                                                                                    Icon::new(
                                                                                        IconName::Copy,
                                                                                    ),
                                                                                    ICON_BTN_COMPACT,
                                                                                    false,
                                                                                    false,
                                                                                    Some(
                                                                                        s.insp_copy_path,
                                                                                    ),
                                                                                    &pal,
                                                                                )
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this, _, window, cx| {
                                                                                            cx.write_to_clipboard(
                                                                                                ClipboardItem::new_string(
                                                                                                    path_copy.clone(),
                                                                                                ),
                                                                                            );
                                                                                            this.notify_info(
                                                                                                tr(this.prefs.language)
                                                                                                    .notif_copied_path,
                                                                                                window,
                                                                                                cx,
                                                                                            );
                                                                                        },
                                                                                    ),
                                                                                ),
                                                                            )
                                                                            .child(
                                                                                icon_btn(
                                                                                    (
                                                                                        "mod-open",
                                                                                        idx,
                                                                                    ),
                                                                                    Icon::new(
                                                                                        IconName::FolderOpen,
                                                                                    ),
                                                                                    ICON_BTN_COMPACT,
                                                                                    false,
                                                                                    false,
                                                                                    Some(
                                                                                        s.ctx_open_location,
                                                                                    ),
                                                                                    &pal,
                                                                                )
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this, _, window, cx| {
                                                                                            this.action_open_location(
                                                                                                Some(path_open.clone()),
                                                                                                mod_name_open.clone(),
                                                                                                window,
                                                                                                cx,
                                                                                            );
                                                                                        },
                                                                                    ),
                                                                                ),
                                                                            ),
                                                                    ),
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
