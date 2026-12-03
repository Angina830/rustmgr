//! Custom integrated Windows titlebar with native `WindowControlArea` drag/snap/controls,
//! live 3-style theme switcher (`Liquid Glass`, `Strict UI`, `Task Manager+`),
//! Light/Dark toggle, and polling speed/pause controls.

use gpui::{Context, IntoElement, Window, WindowControlArea, div, prelude::*, px};

use crate::app::{RustMgrApp, UPDATE_SPEEDS_MS};
use crate::theme::{ColorMode, ThemeStyle};

/// Renders the frameless custom titlebar integrated seamlessly into all 6 themes.
///
/// Interactive controls sit as siblings to dedicated [`WindowControlArea::Drag`] spacers
/// so Windows `WM_NCHITTEST` (`HTCAPTION`) never intercepts button clicks while keeping
/// native Aero Snap, drag-to-move, double-click maximize, and Win11 Snap Layouts intact.
pub fn render_titlebar(
    app: &RustMgrApp,
    window: &Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = &app.palette;
    let is_maximized = window.is_maximized();
    let speed_label = UPDATE_SPEEDS_MS
        .iter()
        .find(|&&(ms, _)| ms == app.prefs.poll_interval_ms)
        .map(|&(_, label)| label)
        .unwrap_or("1.0s");

    div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(40.0))
        .w_full()
        .bg(p.titlebar_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            // Left draggable brand zone
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2p5()
                .pl_3p5()
                .pr_3()
                .h_full()
                .window_control_area(WindowControlArea::Drag)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.0))
                        .rounded(p.radius_control)
                        .bg(p.accent_soft)
                        .border_1()
                        .border_color(p.accent_border)
                        .font_family(p.font_mono)
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(p.accent)
                        .child("R"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child("rustmgr"),
                        )
                        .child(
                            div()
                                .font_family(p.font_mono)
                                .text_size(px(10.0))
                                .text_color(p.text_muted)
                                .child(format!("v{}", sys_core::VERSION)),
                        ),
                ),
        )
        // Left flexible drag spacer
        .child(
            div()
                .flex_1()
                .min_w(px(12.0))
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        // Center interactive 3-style theme switcher + Light/Dark toggle (sibling to Drag areas)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .p(px(2.5))
                        .gap(px(2.0))
                        .rounded(p.radius_control)
                        .bg(p.input_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .children(ThemeStyle::ALL.into_iter().map(|style| {
                            let active = app.prefs.theme.style == style;
                            let id = match style {
                                ThemeStyle::LiquidGlass => "theme-liquid-glass",
                                ThemeStyle::Antigravity => "theme-antigravity",
                                ThemeStyle::TaskManager => "theme-taskmgr",
                            };
                            div()
                                .id(id)
                                .px_2p5()
                                .py(px(3.0))
                                .rounded(px((f32::from(p.radius_control) - 2.0).max(2.0)))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .bg(if active {
                                    p.accent_soft
                                } else {
                                    gpui::transparent_black()
                                })
                                .border_1()
                                .border_color(if active {
                                    p.accent_border
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_color(if active {
                                    p.accent
                                } else {
                                    p.text_secondary
                                })
                                .hover(|s| {
                                    if active {
                                        s
                                    } else {
                                        s.bg(p.row_hover_bg).text_color(p.text_primary)
                                    }
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_theme_style(style, window, cx);
                                }))
                                .child(style.short_label())
                        })),
                )
                .child(
                    div()
                        .id("theme-mode-toggle")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .h(px(26.0))
                        .rounded(p.radius_control)
                        .bg(p.input_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(p.text_primary)
                        .hover(|s| s.bg(p.row_hover_bg).border_color(p.border_strong))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_color_mode(window, cx);
                        }))
                        .child(match app.prefs.theme.mode {
                            ColorMode::Dark => "☾",
                            ColorMode::Light => "☼",
                        })
                        .child(app.prefs.theme.mode.label()),
                ),
        )
        // Right flexible drag spacer
        .child(
            div()
                .flex_1()
                .min_w(px(12.0))
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        // Right polling controls + native Windows min/max/close buttons
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .h_full()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .pr_2()
                        .child(
                            div()
                                .id("btn-pause-resume")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .h(px(26.0))
                                .rounded(p.radius_control)
                                .bg(if app.is_paused {
                                    p.warning_soft
                                } else {
                                    p.input_bg
                                })
                                .border_1()
                                .border_color(if app.is_paused {
                                    p.warning.alpha(0.6)
                                } else {
                                    p.border_subtle
                                })
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(if app.is_paused {
                                    p.warning
                                } else {
                                    p.text_secondary
                                })
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_pause(cx);
                                }))
                                .child(if app.is_paused { "▶ Resume" } else { "❚❚ Pause" }),
                        )
                        .child(
                            div()
                                .id("btn-poll-speed")
                                .px_2()
                                .h(px(26.0))
                                .flex()
                                .items_center()
                                .rounded(p.radius_control)
                                .bg(p.input_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .cursor_pointer()
                                .font_family(p.font_mono)
                                .text_size(px(11.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cycle_update_speed(cx);
                                }))
                                .child(speed_label),
                        )
                        .child(
                            div()
                                .id("btn-refresh-now")
                                .px_2()
                                .h(px(26.0))
                                .flex()
                                .items_center()
                                .rounded(p.radius_control)
                                .bg(p.input_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.poller.refresh_now();
                                    this.show_toast("Snapshot refreshed", false, cx);
                                }))
                                .child("↻"),
                        ),
                )
                .child(
                    // Native Windows caption controls handled directly by GPUI's WM_NCHITTEST + WM_NCLBUTTONUP
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h_full()
                        .child(
                            div()
                                .id("win-min")
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(42.0))
                                .h_full()
                                .window_control_area(WindowControlArea::Min)
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .child("─"),
                        )
                        .child(
                            div()
                                .id("win-max")
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(42.0))
                                .h_full()
                                .window_control_area(WindowControlArea::Max)
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(p.row_hover_bg).text_color(p.text_primary))
                                .child(if is_maximized { "❐" } else { "□" }),
                        )
                        .child(
                            div()
                                .id("win-close")
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(44.0))
                                .h_full()
                                .window_control_area(WindowControlArea::Close)
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(p.text_secondary)
                                .hover(|s| s.bg(gpui::rgb(0xE81123)).text_color(gpui::white()))
                                .child("✕"),
                        ),
                ),
        )
}
