use gpui::{Corner, ElementId, Entity, IntoElement, div, img, prelude::*, px};
use gpui_component::button::Button;
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName, Side, Sizable as _, h_flex, v_flex};

use crate::app::{ExportScope, RustMgrApp};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{CONTROL_HEIGHT, ICON_SIZE, status_dot_label};
use crate::components::ellipsis::ellipsis_text;
use crate::export::ExportFormat;
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

pub(super) fn export_table_button(
    id: &'static str,
    scope: ExportScope,
    lang: crate::i18n::Language,
    p: &ThemePalette,
    entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    Button::new(id)
        .outline()
        .small()
        .h(px(CONTROL_HEIGHT))
        .px_2()
        .bg(p.surface_bg)
        .border_color(p.border_strong)
        .cursor_pointer()
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(
                    Icon::new(AppIcon::Download)
                        .size(px(ICON_SIZE))
                        .flex_shrink_0()
                        .text_color(p.text_primary),
                )
                .child(
                    div()
                        .flex_none()
                        .line_height(gpui::relative(1.0))
                        .text_size(TypeScale::body())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(s.export_label),
                ),
        )
        .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
            let e_csv = entity.clone();
            let e_json = entity.clone();
            menu.check_side(Side::Right)
                .item(
                    PopupMenuItem::new(s.export_csv).on_click(move |_, window, cx| {
                        e_csv.update(cx, |this, cx| {
                            this.action_export_table(scope, ExportFormat::Csv, window, cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(s.export_json).on_click(move |_, window, cx| {
                        e_json.update(cx, |this, cx| {
                            this.action_export_table(scope, ExportFormat::Json, window, cx);
                        });
                    }),
                )
        })
}

pub(super) fn render_tab_header(
    title: &'static str,
    subtitle: &'static str,
    count: usize,
    app: &RustMgrApp,
    p: &ThemePalette,
    actions: gpui::AnyElement,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_3()
        .gap_2()
        .bg(p.surface_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x_3()
                .gap_y_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(180.0))
                        .gap_1()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(TypeScale::title())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .h(px(18.0))
                                        .flex()
                                        .items_center()
                                        .rounded(p.radius_badge)
                                        .bg(p.elevated_bg)
                                        .font_features(tabular_font_features())
                                        .text_size(TypeScale::body_sm())
                                        .text_color(p.text_muted)
                                        .child(count.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(TypeScale::body_sm())
                                .text_color(p.text_muted)
                                .child(ellipsis_text(subtitle)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .max_w_full()
                        .child(
                            div().w(px(196.0)).child(
                                Input::new(&app.extra_search_input)
                                    .small()
                                    .h(px(CONTROL_HEIGHT))
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(IconName::Search)
                                            .size(px(ICON_SIZE))
                                            .text_color(p.text_muted),
                                    ),
                            ),
                        )
                        .child(actions),
                ),
        )
}

pub(super) fn plain_hdr(
    label: &'static str,
    width: Option<f32>,
    right: bool,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .map(|el| match width {
            Some(w) => el.w(px(w)).flex_shrink_0(),
            None => el.flex_1().min_w(px(80.0)),
        })
        .h_full()
        .px_2()
        .items_center()
        .overflow_hidden()
        .map(|el| if right { el.justify_end() } else { el })
        .text_size(TypeScale::body_sm())
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p.text_muted)
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .child(ellipsis_text(label)),
        )
}

pub(super) fn num_cell(width: f32, text: String, color: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2()
        .items_center()
        .justify_end()
        .overflow_hidden()
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .font_features(tabular_font_features())
                .text_size(TypeScale::body())
                .text_color(color)
                .child(ellipsis_text(text)),
        )
}

pub(super) fn text_cell(width: f32, text: String, color: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2()
        .items_center()
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(TypeScale::body())
                .text_color(color)
                .child(ellipsis_text(text)),
        )
}

pub(super) fn status_pill(
    id: impl Into<ElementId>,
    label: &'static str,
    positive: bool,
    p: &ThemePalette,
) -> impl IntoElement {
    status_dot_label(
        id,
        label,
        if positive {
            p.success
        } else {
            p.text_muted.alpha(0.55)
        },
        if positive {
            p.text_primary
        } else {
            p.text_muted
        },
        None,
        p,
    )
}

pub(super) fn small_icon_slot(
    icon: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .size(px(16.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(match icon {
            Some(ri) => img(ri).size(px(15.0)).into_any_element(),
            None => Icon::new(AppIcon::Cpu)
                .xsmall()
                .text_color(p.text_muted)
                .into_any_element(),
        })
}
