//! Minimal native Windows titlebar built on `gpui_component::TitleBar`.
//!
//! Native Windows caption controls (`Minimize`, `Maximize/Restore`, `Close`) and drag/Aero Snap
//! work reliably because `TitleBar` renders outside the workspace `.track_focus(...)` container.
//! Includes quick utility buttons for Run New Task, Always on Top, and native Windows Task Manager.

use gpui::{Context, IntoElement, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Icon, IconName, Sizable as _, TitleBar, h_flex};

use crate::app::{ActiveTab, RustMgrApp};
use crate::assets::AppIcon;
use crate::i18n::tr;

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
            // Left: sidebar toggle + quiet active view title
            h_flex()
                .items_center()
                .gap_2()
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
            // Right (left of native Min/Max/Close): Paused pill, Run task, Always on top, Native Taskmgr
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
