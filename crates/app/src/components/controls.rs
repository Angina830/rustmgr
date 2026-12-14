//! Shared, pixel-exact interactive UI controls (`ActionButton`, `icon_btn`,
//! `status_dot_label`, `segmented_control`).
//!
//! Uses integer pixel heights and even icon dimensions so toolbar buttons,
//! segmented controls, and icon buttons align cleanly without `rem`-scaling drift.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Div, ElementId, FontWeight, Hsla, MouseButton, RenderImage, SharedString, Stateful,
    Window, div, img, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, h_flex};

use crate::assets::AppIcon;
use crate::components::ellipsis::ellipsis_text;
use crate::theme::{Space, ThemePalette, TypeScale};

/// Standard height (`px`) for toolbar buttons, segmented switches, and settings actions.
pub const CONTROL_HEIGHT: f32 = 28.0;

/// Compact square button size (`px`) for titlebar utilities, table row icons, and inspector headers.
pub const ICON_BTN_COMPACT: f32 = 26.0;

/// Even SVG icon size (`px`) used inside `CONTROL_HEIGHT` and `ICON_BTN_COMPACT` controls
/// (`(26 - 14) / 2 = 6px`, `(28 - 2 - 14) / 2 = 6px` vertical padding).
pub const ICON_SIZE: f32 = 14.0;

/// Compact SVG icon size (`px`) used inside `22px` status-bar footer buttons.
pub const FOOTER_ICON_SIZE: f32 = 12.0;

/// Uniform container width (`px`) for Settings segmented switches (`Color mode`, `Language`, `Update interval`).
pub const SETTINGS_SEGMENT_WIDTH: f32 = 224.0;

/// Semantic visual tone for [`action_btn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Outline,
    Primary,
    Danger,
    Warning,
    Ghost,
}

/// Renders a pixel-exact action button (`Outline`, `Primary`, `Danger`, `Warning`, or `Ghost`)
/// with uniform border geometry and crisp hover/active states.
#[allow(clippy::too_many_arguments)]
pub fn action_btn(
    id: impl Into<ElementId>,
    tone: ButtonTone,
    icon: Option<Icon>,
    label: Option<&'static str>,
    disabled: bool,
    height: f32,
    tooltip: Option<&'static str>,
    p: &ThemePalette,
) -> Stateful<Div> {
    let is_compact_footer = height <= 23.0;
    let icon_px = if is_compact_footer {
        FOOTER_ICON_SIZE
    } else {
        ICON_SIZE
    };
    let text_px = if is_compact_footer {
        TypeScale::BODY_SM
    } else {
        TypeScale::BODY
    };
    let pad_x = if is_compact_footer {
        Space::S1
    } else {
        Space::S2
    };
    let gap_px = Space::S1;
    let icon_only = label.is_none();

    let (bg, border, fg, hover_bg, hover_border, hover_fg, active_bg, has_border) = match tone {
        ButtonTone::Outline => (
            p.surface_bg,
            p.border_strong,
            p.text_primary,
            p.row_hover_bg,
            p.text_muted.alpha(0.55),
            p.text_primary,
            p.elevated_bg,
            true,
        ),
        ButtonTone::Primary => (
            p.accent,
            p.accent,
            p.text_on_accent,
            p.accent_hover,
            p.accent_hover,
            p.text_on_accent,
            p.accent.alpha(0.85),
            true,
        ),
        ButtonTone::Danger => (
            p.danger_soft(),
            p.danger_border(),
            p.danger_text(),
            p.danger_soft_hover(),
            p.danger_border_hover(),
            p.danger_text(),
            p.danger_soft_active(),
            true,
        ),
        ButtonTone::Warning => (
            p.warning_soft,
            p.warning.alpha(0.48),
            p.warning,
            p.warning.alpha(0.24),
            p.warning.alpha(0.80),
            p.warning,
            p.warning.alpha(0.32),
            true,
        ),
        ButtonTone::Ghost => (
            gpui::transparent_black(),
            gpui::transparent_black(),
            p.text_secondary,
            p.row_hover_bg,
            gpui::transparent_black(),
            p.text_primary,
            p.elevated_bg,
            false,
        ),
    };

    h_flex()
        .id(id)
        .h(px(height))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(gap_px))
        .map(|el| {
            if icon_only {
                el.w(px(height)).p_0()
            } else {
                el.px(px(pad_x))
            }
        })
        .rounded(p.radius_control)
        .when(has_border, |el| el.border_1().border_color(border))
        .bg(bg)
        .text_color(fg)
        .text_size(px(text_px))
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if disabled {
                el.opacity(0.45)
                    .cursor_default()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
            } else {
                el.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
                    .hover(move |st| {
                        let st = st.bg(hover_bg).text_color(hover_fg);
                        if has_border {
                            st.border_color(hover_border)
                        } else {
                            st
                        }
                    })
                    .active(move |st| st.bg(active_bg))
            }
        })
        .when_some(tooltip, |el, tip| {
            el.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        })
        .when_some(icon, |el, ic| {
            el.child(ic.size(px(icon_px)).flex_shrink_0())
        })
        .when_some(label, |el, lbl| {
            el.child(
                div()
                    .flex_none()
                    .line_height(gpui::relative(1.0))
                    .whitespace_nowrap()
                    .child(lbl),
            )
        })
}

/// Renders a square, dead-center icon button at an exact even pixel dimension.
pub fn icon_btn(
    id: impl Into<ElementId>,
    icon: Icon,
    size_px: f32,
    active: bool,
    outlined: bool,
    tooltip: Option<&'static str>,
    p: &ThemePalette,
) -> Stateful<Div> {
    let tone = if active {
        ButtonTone::Primary
    } else if outlined {
        ButtonTone::Outline
    } else {
        ButtonTone::Ghost
    };
    action_btn(id, tone, Some(icon), None, false, size_px, tooltip, p)
}

/// Renders a process icon inside a fixed square slot, falling back to a muted
/// [`AppIcon::AppWindow`] placeholder when no executable icon is available.
pub fn render_process_icon(
    icon: Option<Arc<RenderImage>>,
    slot_px: f32,
    img_px: f32,
    p: &ThemePalette,
) -> Div {
    let container = div()
        .w(px(slot_px))
        .h(px(slot_px))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();

    match icon {
        Some(ri) => container.child(img(ri).size(px(img_px)).rounded(px(2.0))),
        None => container.child(
            Icon::new(AppIcon::AppWindow)
                .size(px((img_px - 2.0).max(12.0)))
                .text_color(p.text_muted),
        ),
    }
}

/// Renders a quiet colored 6px status dot next to crisp neutral text (no filled box or border).
pub fn status_dot_label(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    dot_color: Hsla,
    text_color: Hsla,
    tooltip: Option<String>,
    _p: &ThemePalette,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .min_w_0()
        .items_center()
        .gap_1()
        .when_some(tooltip, |el, tip| {
            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(
            div()
                .size(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(dot_color),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_size(TypeScale::body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_color)
                .child(ellipsis_text(label.into())),
        )
}

/// One selectable option inside [`segmented_control`].
pub struct SegmentedOption {
    pub icon: Option<Icon>,
    pub label: &'static str,
}

impl SegmentedOption {
    #[must_use]
    pub fn new(label: &'static str) -> Self {
        Self { icon: None, label }
    }

    #[must_use]
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

type SegmentSelectCb = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Renders a uniform segmented control with exact `CONTROL_HEIGHT` (`28px`) and integer alignment.
#[allow(clippy::too_many_arguments)]
pub fn segmented_control(
    id_prefix: &'static str,
    options: Vec<SegmentedOption>,
    selected_idx: usize,
    width: Option<f32>,
    full_width: bool,
    equal_segments: bool,
    use_accent: bool,
    p: &ThemePalette,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let cb: SegmentSelectCb = Rc::new(on_select);
    let container = h_flex()
        .h(px(CONTROL_HEIGHT))
        .flex_shrink_0()
        .p(px(2.0))
        .gap(px(2.0))
        .items_center()
        .rounded(p.radius_control)
        .bg(p.input_bg)
        .border_1()
        .border_color(p.border_subtle)
        .map(|el| {
            if full_width {
                el.w_full()
            } else if let Some(w) = width {
                el.w(px(w))
            } else {
                el
            }
        });

    container.children(options.into_iter().enumerate().map(|(idx, opt)| {
        let active = idx == selected_idx;
        let on_click_cb = cb.clone();
        let (seg_bg, seg_border, seg_fg, seg_weight) = if active {
            if use_accent {
                (p.accent, p.accent, p.text_on_accent, FontWeight::MEDIUM)
            } else {
                (
                    p.elevated_bg,
                    p.border_strong.alpha(0.60),
                    p.text_primary,
                    FontWeight::MEDIUM,
                )
            }
        } else {
            (
                gpui::transparent_black(),
                gpui::transparent_black(),
                p.text_secondary,
                FontWeight::NORMAL,
            )
        };
        let hover_bg = if active {
            if use_accent {
                p.accent_hover
            } else {
                p.elevated_bg
            }
        } else {
            p.row_hover_bg
        };
        let hover_fg = if active { seg_fg } else { p.text_primary };

        h_flex()
            .id((id_prefix, idx))
            .h_full()
            .map(|el| {
                if equal_segments {
                    el.flex_1().min_w_0().px_2()
                } else {
                    el.flex_shrink_0().px_2()
                }
            })
            .items_center()
            .justify_center()
            .gap_1()
            .rounded(px(4.0))
            .bg(seg_bg)
            .when(active && !use_accent, |el| {
                el.border_1().border_color(seg_border)
            })
            .text_size(TypeScale::body())
            .font_weight(seg_weight)
            .text_color(seg_fg)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.prevent_default();
            })
            .hover(move |st| st.bg(hover_bg).text_color(hover_fg))
            .on_click(move |_, window, cx| {
                on_click_cb(idx, window, cx);
            })
            .when_some(opt.icon, |el, ic| {
                el.child(ic.size(px(ICON_SIZE)).flex_shrink_0())
            })
            .child(
                div()
                    .flex_none()
                    .line_height(gpui::relative(1.0))
                    .whitespace_nowrap()
                    .child(opt.label),
            )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_and_icon_dimensions_yield_exact_integer_centering() {
        let compact_pad = ICON_BTN_COMPACT - ICON_SIZE;
        assert_eq!(compact_pad % 2.0, 0.0);
        assert!(compact_pad >= 10.0);

        let bordered_inner_pad = (CONTROL_HEIGHT - 2.0) - ICON_SIZE;
        assert_eq!(bordered_inner_pad % 2.0, 0.0);
        assert!(bordered_inner_pad >= 10.0);

        let footer_pad = 22.0 - FOOTER_ICON_SIZE;
        assert_eq!(footer_pad % 2.0, 0.0);
    }

    #[test]
    fn settings_segment_width_accommodates_two_and_three_segments() {
        let inner = SETTINGS_SEGMENT_WIDTH - 4.0; // 2px padding each side
        let two_seg_w = (inner - 2.0) * 0.5;
        let three_seg_w = (inner - 4.0) / 3.0;
        assert!(two_seg_w >= 100.0);
        assert!(three_seg_w >= 68.0);
    }
}
