//! Minimal native Windows titlebar built on `gpui_component::TitleBar`.
//!
//! Native Windows caption controls (`Minimize`, `Maximize/Restore`, `Close`) and drag/Aero Snap
//! work reliably because `TitleBar` renders outside the workspace `.track_focus(...)` container.
//! Includes quick utility buttons for UAC Administrator elevation (or Admin status badge),
//! Run New Task, Always on Top, and native Windows Task Manager.

use gpui::{Context, IntoElement, Window, div, img, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, TitleBar, h_flex};

use crate::app::{ActiveTab, RustMgrApp};
use crate::assets::{APP_ICON_PNG_PATH, AppIcon};
use crate::i18n::{Strings, tr};
use crate::theme::ThemePalette;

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
            // Left: app brand icon + sidebar toggle + quiet active view title
            h_flex()
                .items_center()
                .gap_2()
                .child(img(APP_ICON_PNG_PATH).size(px(16.0)).flex_shrink_0())
                .when(!app.prefs.less_details, |el| {
                    el.child(
                        Button::new("titlebar-toggle-sidebar")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(sidebar_icon))
                            .tooltip(s.toggle_sidebar_tip)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sidebar_collapsed(cx);
                            })),
                    )
                })
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_secondary)
                        .child(view_title),
                ),
        )
        .child(
            // Right (left of native Min/Max/Close): Paused pill, UAC / Admin, Run task, Always on top, Native Taskmgr
            h_flex()
                .items_center()
                .gap_1()
                .pr_2()
                .when(app.is_paused, |el| {
                    el.child(
                        Button::new("titlebar-paused-pill")
                            .warning()
                            .xsmall()
                            .icon(Icon::new(AppIcon::Play))
                            .label(s.paused)
                            .tooltip(s.resume_tip)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_pause(cx);
                            })),
                    )
                })
                .child(render_uac_control(app, s, p, cx))
                .child(div().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(p.divider))
                .child(
                    Button::new("titlebar-run-task")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(AppIcon::Terminal))
                        .tooltip(s.run_new_task_tip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_run_task_dialog(window, cx);
                        })),
                )
                .child(
                    Button::new("titlebar-always-on-top")
                        .xsmall()
                        .map(|btn| {
                            if is_topmost {
                                btn.primary()
                            } else {
                                btn.ghost()
                            }
                        })
                        .icon(Icon::new(AppIcon::Pin))
                        .tooltip(s.always_on_top_tip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_always_on_top(window, cx);
                        })),
                )
                .child(
                    Button::new("titlebar-native-taskmgr")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(AppIcon::AppWindow))
                        .tooltip(s.open_native_taskmgr_tip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.action_launch_native_taskmgr(window, cx);
                        })),
                ),
        )
}

fn render_uac_control(
    app: &RustMgrApp,
    s: &'static Strings,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    if app.is_elevated {
        let elevated_tip = s.uac_elevated_tip;
        h_flex()
            .id("titlebar-admin-badge")
            .items_center()
            .gap_1()
            .h(px(22.0))
            .px_2()
            .rounded(p.radius_control)
            .bg(p.eco_soft)
            .border_1()
            .border_color(p.eco.alpha(0.35))
            .tooltip(move |window, cx| Tooltip::new(elevated_tip).build(window, cx))
            .child(
                Icon::new(AppIcon::ShieldCheck)
                    .size(px(12.0))
                    .text_color(p.eco),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.eco)
                    .whitespace_nowrap()
                    .child(s.uac_admin_badge),
            )
            .into_any_element()
    } else {
        let elevating = app.elevation_in_progress;
        let service_connected = app.service_connected;
        let service_tip = s.service_connected_tip;

        h_flex()
            .items_center()
            .gap_1()
            .when(service_connected, |el| {
                el.child(
                    h_flex()
                        .id("titlebar-service-badge")
                        .items_center()
                        .gap_1()
                        .h(px(22.0))
                        .px_2()
                        .rounded(p.radius_control)
                        .bg(p.accent_soft)
                        .border_1()
                        .border_color(p.accent_border)
                        .cursor_pointer()
                        .hover(|st| st.bg(p.accent.alpha(0.22)))
                        .tooltip(move |window, cx| Tooltip::new(service_tip).build(window, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_system_integration_settings(cx);
                        }))
                        .child(
                            Icon::new(AppIcon::Server)
                                .size(px(11.5))
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.accent)
                                .whitespace_nowrap()
                                .child(s.service_badge),
                        ),
                )
            })
            .child(
                Button::new("titlebar-uac-elevate")
                    .outline()
                    .xsmall()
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
            .into_any_element()
    }
}
