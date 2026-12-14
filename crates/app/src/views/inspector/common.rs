use gpui::{Context, Hsla, IntoElement, div, img, prelude::*, px};
use gpui_component::button::Button;
use gpui_component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use sys_core::inspector::IntegrityLevel;

use crate::app::RustMgrApp;
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

pub(super) fn inspector_padded_state(child: impl IntoElement) -> impl IntoElement {
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .pl_3()
        .pr_4()
        .py_3()
        .child(child)
}

pub(super) fn inspector_card(p: &ThemePalette) -> gpui::Div {
    v_flex()
        .w_full()
        .min_w_0()
        .px_3()
        .py_2()
        .gap_1()
        .rounded(p.radius_control)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
}

pub(super) fn inspector_section_label(text: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .pb_1()
        .text_size(TypeScale::body_sm())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_secondary)
        .child(text)
}

pub(super) fn kv_row(label: &'static str, value: String, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1()
        .child(
            div()
                .flex_shrink_0()
                .text_size(TypeScale::body_sm())
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .font_features(tabular_font_features())
                .text_size(TypeScale::body_sm())
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p.text_primary)
                .child(ellipsis_text(value)),
        )
}

pub(super) fn badge_pill(
    label: impl Into<gpui::SharedString>,
    fg: Hsla,
    bg: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_1()
        .h(px(16.0))
        .flex()
        .items_center()
        .rounded(p.radius_badge)
        .bg(bg)
        .font_features(tabular_font_features())
        .text_size(TypeScale::caption())
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.into())
}

/// Truncating badge pill safe for constrained `flex_1` rows (uses [`ellipsis_text`] so long
/// localized labels such as Russian kernel wait reasons never push sibling columns off-screen).
pub(super) fn badge_pill_truncating(
    label: impl Into<gpui::SharedString>,
    fg: Hsla,
    bg: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .px_1()
        .h(px(16.0))
        .flex()
        .items_center()
        .rounded(p.radius_badge)
        .bg(bg)
        .font_features(tabular_font_features())
        .text_size(TypeScale::caption())
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(ellipsis_text(label))
}

pub(super) fn muted_notice(
    text: impl Into<gpui::SharedString>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .py_1()
        .text_size(TypeScale::body_sm())
        .text_color(p.text_muted)
        .child(text.into())
}

pub(super) fn access_denied_notice(
    uac_btn_id: &'static str,
    text: &'static str,
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let show_uac = !app.is_elevated;
    let elevating = app.elevation_in_progress;

    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_2()
        .py_2()
        .rounded(p.radius_control)
        .bg(p.warning_soft)
        .border_1()
        .border_color(p.warning.alpha(0.35))
        .child(
            Icon::new(AppIcon::Shield)
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(p.warning),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(TypeScale::body_sm())
                .text_color(p.text_secondary)
                .child(text),
        )
        .when(show_uac, |el| {
            el.child(
                Button::new(uac_btn_id)
                    .outline()
                    .xsmall()
                    .flex_shrink_0()
                    .disabled(elevating)
                    .icon(Icon::new(AppIcon::ShieldUac).text_color(p.warning))
                    .label(s.uac_btn)
                    .tooltip(if elevating {
                        s.uac_elevating_tip
                    } else {
                        s.uac_elevate_tip
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.action_restart_as_admin(window, cx);
                    })),
            )
        })
}

pub(super) fn integrity_colors(level: IntegrityLevel, p: &ThemePalette) -> (Hsla, Hsla) {
    match level {
        IntegrityLevel::ProtectedProcess => (p.danger, p.danger.alpha(0.15)),
        IntegrityLevel::System => (p.accent, p.accent_soft),
        IntegrityLevel::High => (p.warning, p.warning_soft),
        IntegrityLevel::Medium | IntegrityLevel::MediumPlus => (p.text_primary, p.elevated_bg),
        IntegrityLevel::Low | IntegrityLevel::Untrusted => (p.eco, p.eco_soft),
        IntegrityLevel::Unknown => (p.text_muted, p.elevated_bg),
    }
}

pub(super) fn render_icon_slot(
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .size(px(18.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(render_img) = icon_img {
            img(render_img)
                .size(px(16.0))
                .rounded(px(2.0))
                .into_any_element()
        } else {
            Icon::new(AppIcon::AppWindow)
                .size(px(14.0))
                .text_color(p.text_muted)
                .into_any_element()
        })
}
