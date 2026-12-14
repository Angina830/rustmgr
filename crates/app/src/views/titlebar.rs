//! Minimal native Windows titlebar built on `gpui_component::TitleBar`.
//!
//! Native Windows caption controls (`Minimize`, `Maximize/Restore`, `Close`) and drag/Aero Snap
//! work reliably because `TitleBar` renders outside the workspace `.track_focus(...)` container.
//! Includes quick utility buttons for UAC Administrator elevation (or Admin status badge),
//! Run New Task, Always on Top, and native Windows Task Manager.

use gpui::{Context, Div, IntoElement, MouseButton, Stateful, Window, div, img, prelude::*, px};
use gpui_component::{Icon, IconName, TitleBar, h_flex};

use crate::app::{ActiveTab, RustMgrApp};
use crate::assets::{APP_ICON_PNG_PATH, AppIcon};
use crate::components::controls::{
    ButtonTone, ICON_BTN_COMPACT, action_btn, icon_btn, status_dot_label,
};
use crate::i18n::{Strings, tr};
use crate::theme::{ThemePalette, TypeScale};

/// Marks a clickable control inside `TitleBar` as `HTCLIENT` (`.occlude()`) and stops
/// left `MouseDown` from triggering `TitleBar`'s window-drag handler while keeping
/// `on_click` working and leaving empty titlebar space draggable.
fn titlebar_interactive(el: Stateful<Div>) -> Stateful<Div> {
    el.occlude()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            cx.stop_propagation();
            window.prevent_default();
        })
}

/// Renders the integrated titlebar with native Windows caption controls and quick utility buttons.
pub fn render_titlebar(
    app: &RustMgrApp,
    _window: &Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = &app.palette;
    let s = tr(app.prefs.language);
    let view_title = if app.prefs.less_details {
        s.tab_processes
    } else {
        match app.active_tab {
            ActiveTab::Processes => s.tab_processes,
            ActiveTab::Performance => s.tab_performance,
            ActiveTab::AppHistory => s.tab_app_history,
            ActiveTab::Startup => s.tab_startup,
            ActiveTab::Users => s.tab_users,
            ActiveTab::Details => s.tab_details,
            ActiveTab::Services => s.tab_services,
            ActiveTab::Settings => s.tab_settings,
        }
    };

    let sidebar_icon = if app.prefs.sidebar_collapsed {
        IconName::PanelLeftOpen
    } else {
        IconName::PanelLeftClose
    };
    let is_topmost = app.prefs.always_on_top;

    TitleBar::new()
        .bg(p.titlebar_bg)
        .border_color(p.border_subtle)
        .child(
            // Left: app brand icon (centered over the 48px collapsed sidebar) + toggle + active view title
            if app.prefs.less_details {
                h_flex()
                    .items_center()
                    .pl_1()
                    .gap_2()
                    .child(img(APP_ICON_PNG_PATH).size(px(20.0)).flex_shrink_0())
                    .child(
                        div()
                            .text_size(TypeScale::body_lg())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.text_secondary)
                            .child(view_title),
                    )
                    .into_any_element()
            } else {
                h_flex()
                    .items_center()
                    .child(
                        // `TitleBar` has 12px left padding; `36px` slot reaches the exact 48px sidebar seam
                        // with 2px + 20px icon + 14px = symmetric 14px margins around x = 24px.
                        h_flex()
                            .w(px(36.0))
                            .h_full()
                            .items_center()
                            .pl(px(2.0))
                            .child(img(APP_ICON_PNG_PATH).size(px(20.0)).flex_shrink_0()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .pl_2()
                            .gap_2()
                            .child(
                                titlebar_interactive(icon_btn(
                                    "titlebar-toggle-sidebar",
                                    Icon::new(sidebar_icon),
                                    ICON_BTN_COMPACT,
                                    false,
                                    false,
                                    Some(s.toggle_sidebar_tip),
                                    p,
                                ))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.toggle_sidebar_collapsed(cx);
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .text_size(TypeScale::body_lg())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.text_secondary)
                                    .child(view_title),
                            ),
                    )
                    .into_any_element()
            },
        )
        .child(
            // Right (left of native Min/Max/Close): Paused pill, UAC / Admin, dividers, Run task, Always on top, Native Taskmgr
            h_flex()
                .items_center()
                .gap_1()
                .pr_1()
                .when(app.is_paused, |el| {
                    el.child(
                        titlebar_interactive(action_btn(
                            "titlebar-paused-pill",
                            ButtonTone::Warning,
                            Some(Icon::new(AppIcon::Play)),
                            Some(s.paused),
                            false,
                            24.0,
                            Some(s.resume_tip),
                            p,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_pause(cx);
                        })),
                    )
                })
                .child(render_uac_control(app, s, p, cx))
                .child(div().w(px(1.0)).h(px(14.0)).mx_1().bg(p.divider))
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            titlebar_interactive(icon_btn(
                                "titlebar-run-task",
                                Icon::new(AppIcon::Terminal),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.run_new_task_tip),
                                p,
                            ))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_run_task_dialog(window, cx);
                                },
                            )),
                        )
                        .child(
                            titlebar_interactive(icon_btn(
                                "titlebar-always-on-top",
                                Icon::new(AppIcon::Pin),
                                ICON_BTN_COMPACT,
                                is_topmost,
                                false,
                                Some(s.always_on_top_tip),
                                p,
                            ))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.toggle_always_on_top(window, cx);
                                },
                            )),
                        )
                        .child(
                            titlebar_interactive(icon_btn(
                                "titlebar-native-taskmgr",
                                Icon::new(AppIcon::AppWindow),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.open_native_taskmgr_tip),
                                p,
                            ))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.action_launch_native_taskmgr(window, cx);
                                },
                            )),
                        ),
                )
                .child(div().w(px(1.0)).h(px(14.0)).mx_1().bg(p.divider)),
        )
}

fn render_uac_control(
    app: &RustMgrApp,
    s: &'static Strings,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    if app.is_elevated {
        div()
            .px_2()
            .child(status_dot_label(
                "titlebar-admin-badge",
                s.uac_admin_badge,
                p.eco,
                p.text_secondary,
                Some(s.uac_elevated_tip.to_string()),
                p,
            ))
            .into_any_element()
    } else {
        let elevating = app.elevation_in_progress;
        let service_connected = app.service_connected;

        h_flex()
            .items_center()
            .gap_1()
            .when(service_connected, |el| {
                el.child(
                    titlebar_interactive(status_dot_label(
                        "titlebar-service-badge",
                        s.service_badge,
                        p.accent,
                        p.text_secondary,
                        Some(s.service_connected_tip.to_string()),
                        p,
                    ))
                    .h(px(24.0))
                    .px_2()
                    .rounded(p.radius_control)
                    .cursor_pointer()
                    .hover(|st| st.bg(p.row_hover_bg).text_color(p.text_primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_system_integration_settings(cx);
                    })),
                )
            })
            .child(
                titlebar_interactive(action_btn(
                    "titlebar-uac-elevate",
                    ButtonTone::Outline,
                    Some(Icon::new(AppIcon::ShieldUac).text_color(p.warning)),
                    Some(s.uac_btn),
                    elevating,
                    24.0,
                    Some(if elevating {
                        s.uac_elevating_tip
                    } else {
                        s.uac_elevate_tip
                    }),
                    p,
                ))
                .when(!elevating, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.action_restart_as_admin(window, cx);
                    }))
                }),
            )
            .into_any_element()
    }
}
