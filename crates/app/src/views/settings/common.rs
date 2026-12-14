use gpui::{IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::{Icon, h_flex, v_flex};

use crate::components::controls::ICON_SIZE;
use crate::theme::{ThemePalette, TypeScale};

pub(super) fn settings_group_card(
    title: &'static str,
    subtitle: &'static str,
    icon: Icon,
    column_w: f32,
    p: &ThemePalette,
) -> gpui::Div {
    v_flex()
        .w(px(column_w))
        .min_w_0()
        .flex_shrink_0()
        .p_4()
        .gap_3()
        .rounded(p.radius_surface)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(28.0))
                        .flex_shrink_0()
                        .rounded(p.radius_control)
                        .bg(p.accent_soft)
                        .border_1()
                        .border_color(p.accent_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon.size(px(ICON_SIZE)).text_color(p.accent)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(TypeScale::title())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(TypeScale::body_sm())
                                .text_color(p.text_muted)
                                .child(subtitle),
                        ),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
}

pub(super) fn setting_row(
    title: &'static str,
    subtitle: &'static str,
    p: &ThemePalette,
    control: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(TypeScale::body_lg())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_muted)
                        .child(subtitle),
                ),
        )
        .child(div().flex_shrink_0().child(control))
}
