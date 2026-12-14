use gpui::{Entity, IntoElement, div, prelude::*, px};
use gpui_component::{h_flex, v_flex};

use crate::app::RustMgrApp;
use crate::theme::{ThemeId, ThemePalette, ThemeStyle, TypeScale};

pub(super) fn render_style_preview_card(
    app: &RustMgrApp,
    style: ThemeStyle,
    card_w: f32,
    active_palette: &ThemePalette,
    app_entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let selected = app.prefs.theme.style == style;
    let preview = ThemePalette::for_theme(ThemeId {
        style,
        mode: app.prefs.theme.mode,
    });
    let id = match style {
        ThemeStyle::Antigravity => "style-card-strict",
        ThemeStyle::TaskManager => "style-card-taskmgr",
    };

    v_flex()
        .id(id)
        .w(px(card_w))
        .flex_shrink_0()
        .min_w_0()
        .p_3()
        .gap_2()
        .rounded(active_palette.radius_surface)
        .bg(if selected {
            active_palette.accent_soft
        } else {
            active_palette.panel_bg
        })
        .border_1()
        .border_color(if selected {
            active_palette.accent
        } else {
            active_palette.border_subtle
        })
        .cursor_pointer()
        .hover(|s| {
            if selected {
                s
            } else {
                s.bg(active_palette.row_hover_bg)
                    .border_color(active_palette.border_strong)
            }
        })
        .on_click(move |_, window, cx| {
            app_entity.update(cx, |this, cx| {
                this.set_theme_style(style, window, cx);
            });
        })
        // Miniature window wireframe preview using that style's real tokens
        .child(
            h_flex()
                .h(px(64.0))
                .w_full()
                .flex_shrink_0()
                .rounded(preview.radius_control)
                .bg(preview.canvas_bg)
                .border_1()
                .border_color(preview.border_strong)
                .overflow_hidden()
                .child(
                    v_flex()
                        .w(px(40.0))
                        .h_full()
                        .p_1()
                        .gap_1()
                        .bg(preview.sidebar_bg)
                        .border_r_1()
                        .border_color(preview.border_subtle)
                        .child(
                            div()
                                .h(px(5.0))
                                .w_full()
                                .rounded(px(2.0))
                                .bg(preview.accent),
                        )
                        .child(
                            div()
                                .h(px(5.0))
                                .w(px(24.0))
                                .rounded(px(2.0))
                                .bg(preview.border_strong),
                        )
                        .child(
                            div()
                                .h(px(5.0))
                                .w(px(20.0))
                                .rounded(px(2.0))
                                .bg(preview.border_strong.alpha(0.6)),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .h_full()
                        .p_2()
                        .gap_1()
                        .bg(preview.panel_bg)
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .h(px(5.0))
                                        .w(px(46.0))
                                        .rounded(px(2.0))
                                        .bg(preview.text_primary.alpha(0.75)),
                                )
                                .child(
                                    div()
                                        .h(px(5.0))
                                        .w(px(22.0))
                                        .rounded(px(2.0))
                                        .bg(preview.chart_cpu),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .w_full()
                                .rounded(px(3.0))
                                .bg(preview.chart_bg)
                                .border_1()
                                .border_color(preview.border_subtle)
                                .child(
                                    h_flex()
                                        .size_full()
                                        .items_end()
                                        .px_1()
                                        .pb_1()
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex_1()
                                                .h(px(10.0))
                                                .rounded_t(px(1.5))
                                                .bg(preview.chart_cpu.alpha(0.65)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .h(px(18.0))
                                                .rounded_t(px(1.5))
                                                .bg(preview.chart_memory.alpha(0.65)),
                                        )
                                        .child(div().flex_1().h(px(13.0)).rounded_t(px(1.5)).bg(
                                            if preview.use_heat_map_cells {
                                                gpui::hsla(0.09, 0.90, 0.52, 0.78)
                                            } else {
                                                preview.chart_disk.alpha(0.65)
                                            },
                                        )),
                                ),
                        ),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(TypeScale::body_lg())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(active_palette.text_primary)
                                .child(style.label_i18n(lang)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(TypeScale::body_sm())
                        .text_color(active_palette.text_muted)
                        .child(style.description_i18n(lang)),
                ),
        )
}
