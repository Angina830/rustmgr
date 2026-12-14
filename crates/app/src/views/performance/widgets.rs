use gpui::{ClipboardItem, Entity, Hsla, IntoElement, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::progress::Progress;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::app::RustMgrApp;
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_bytes, format_percent_int};
use crate::i18n::{Language, tr};
use crate::theme::{ThemePalette, TypeScale};

pub(super) fn chart_axis_header(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .justify_between()
        .text_size(TypeScale::body_sm())
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(
            div()
                .font_features(tabular_font_features())
                .child(right.to_string()),
        )
}

pub(super) fn chart_axis_footer(left: &str, right: &str, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .justify_between()
        .font_features(tabular_font_features())
        .text_size(TypeScale::body_sm())
        .text_color(p.text_muted)
        .child(left.to_string())
        .child(right.to_string())
}

pub(super) fn section_heading(title: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .text_size(TypeScale::body_lg())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_primary)
        .child(title)
}

pub(super) fn metric_readout(
    label: &'static str,
    value: String,
    accent: Option<Hsla>,
    p: &ThemePalette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .min_w_0()
        .child(
            div()
                .text_size(TypeScale::body_sm())
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .whitespace_nowrap()
                .font_features(tabular_font_features())
                .text_size(TypeScale::title())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(accent.unwrap_or(p.text_primary))
                .child(value),
        )
}

pub(super) fn legend_dot(color: Hsla, text: String, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .whitespace_nowrap()
        .child(div().flex_shrink_0().size(px(8.0)).rounded_full().bg(color))
        .child(div().text_color(p.text_secondary).child(text))
}

pub(super) fn engine_meter(
    label: &'static str,
    pct: f32,
    color: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .min_w_0()
        .child(
            h_flex()
                .justify_between()
                .gap_1()
                .text_size(TypeScale::body_sm())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_font_features())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(format_percent_int(pct)),
                ),
        )
        .child(Progress::new().h(px(5.0)).bg(color).value(pct))
}

pub(super) fn vram_meter(
    label: &'static str,
    used: u64,
    total: u64,
    pct: f32,
    color: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .min_w_0()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .text_size(TypeScale::body())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .font_features(tabular_font_features())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(format!("{} / {}", format_bytes(used), format_bytes(total))),
                ),
        )
        .child(Progress::new().h(px(6.0)).bg(color).value(pct))
}

pub(super) fn perf_copy_summary_button(
    id: &'static str,
    summary: String,
    lang: Language,
    entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Copy))
        .label(s.perf_copy_summary)
        .on_click(move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(summary.clone()));
            entity.update(cx, |this, cx| {
                this.notify_subtle_info(
                    tr(this.prefs.language).notif_copied_perf_summary,
                    window,
                    cx,
                );
            });
        })
}
