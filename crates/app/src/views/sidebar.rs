//! Collapsible left navigation rail built on `gpui_component::sidebar::Sidebar`,
//! housing all 7 core Task Manager workspaces (`Processes`, `Performance`, `App history`,
//! `Startup apps`, `Users`, `Details`, `Services`), a compact live load readout,
//! and the bottom-left `Settings` button — with smooth animated collapse/expand width.

use gpui::{Context, Hsla, IntoElement, div, prelude::*, px, relative};
use gpui_component::sidebar::{Sidebar, SidebarFooter, SidebarMenu, SidebarMenuItem};
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::app::{ActiveTab, RustMgrApp};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::format_percent_int;
use crate::i18n::tr;
use crate::theme::ThemePalette;

/// Renders the left navigation sidebar with smooth width interpolation (212px <-> 52px).
pub fn render_sidebar(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = &app.palette;
    let s = tr(app.prefs.language);
    let collapsed = app.prefs.sidebar_collapsed;
    let width_px = app.animated_sidebar_width();
    let show_labels = width_px > 120.0;

    let proc_count = app
        .snapshot
        .processes
        .iter()
        .filter(|pr| pr.pid != 0)
        .count();
    let cpu_pct = app.snapshot.cpu.total_percent.clamp(0.0, 100.0);
    let mem_pct = app.snapshot.memory.usage_percent.clamp(0.0, 100.0);
    let gpu_pct = app.snapshot.gpu.overall_percent.clamp(0.0, 100.0);
    let tnum = tabular_font_features();

    let count_badge = |text: String, active: bool| {
        div()
            .text_size(px(11.0))
            .font_features(tnum.clone())
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(if active { p.accent } else { p.text_muted })
            .child(text)
    };

    let nav_item = |tab: ActiveTab, label: &'static str, icon: AppIcon, badge: Option<String>| {
        let active = app.active_tab == tab;
        let entity = cx.entity();
        let mut item = SidebarMenuItem::new(label)
            .icon(Icon::new(icon))
            .active(active)
            .on_click(move |_, _, cx| {
                entity.update(cx, |this, cx| {
                    this.set_active_tab(tab, cx);
                });
            });
        if let Some(b) = badge {
            item = item.suffix(count_badge(b, active));
        }
        item
    };

    let startup_badge = app.startup_entries.as_ref().map(|v| {
        let enabled = v.iter().filter(|e| e.enabled).count();
        enabled.to_string()
    });
    let services_badge = app.services_list.as_ref().map(|v| {
        let running = v
            .iter()
            .filter(|sv| sv.state == sys_core::services::ServiceState::Running)
            .count();
        running.to_string()
    });

    let settings_active = app.active_tab == ActiveTab::Settings;
    let entity_settings = cx.entity();

    Sidebar::left()
        .w(px(width_px))
        .flex_shrink_0()
        .collapsed(collapsed || !show_labels)
        .collapsible(true)
        .bg(p.sidebar_bg)
        .border_color(p.border_subtle)
        .child(
            SidebarMenu::new()
                .child(nav_item(
                    ActiveTab::Processes,
                    s.tab_processes,
                    AppIcon::Layers,
                    Some(proc_count.to_string()),
                ))
                .child(nav_item(
                    ActiveTab::Performance,
                    s.tab_performance,
                    AppIcon::Activity,
                    Some(format_percent_int(cpu_pct)),
                ))
                .child(nav_item(
                    ActiveTab::AppHistory,
                    s.tab_app_history,
                    AppIcon::Clock,
                    None,
                ))
                .child(nav_item(
                    ActiveTab::Startup,
                    s.tab_startup,
                    AppIcon::Rocket,
                    startup_badge,
                ))
                .child(nav_item(
                    ActiveTab::Users,
                    s.tab_users,
                    AppIcon::Users,
                    None,
                ))
                .child(nav_item(
                    ActiveTab::Details,
                    s.tab_details,
                    AppIcon::List,
                    None,
                ))
                .child(nav_item(
                    ActiveTab::Services,
                    s.tab_services,
                    AppIcon::Server,
                    services_badge,
                )),
        )
        .footer(
            SidebarFooter::new()
                .p_0()
                .child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .when(show_labels, |el| {
                            el.child(
                                v_flex()
                                    .w_full()
                                    .px_2p5()
                                    .py_2()
                                    .gap_1p5()
                                    .rounded(p.radius_control)
                                    .bg(p.surface_bg)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .child(mini_meter(s.cpu_short, cpu_pct, p.chart_cpu, p))
                                    .child(mini_meter(s.ram_short, mem_pct, p.chart_memory, p))
                                    .child(mini_meter(s.col_gpu, gpu_pct, p.chart_gpu, p)),
                            )
                        })
                        .child(
                            h_flex()
                                .id("sidebar-settings-btn")
                                .w_full()
                                .px_2()
                                .py_1p5()
                                .rounded(p.radius_control)
                                .bg(if settings_active {
                                    p.accent_soft
                                } else {
                                    gpui::transparent_black()
                                })
                                .items_center()
                                .when(!show_labels, |el| el.justify_center())
                                .gap_2()
                                .cursor_pointer()
                                .hover(|st| {
                                    if settings_active {
                                        st
                                    } else {
                                        st.bg(p.row_hover_bg)
                                    }
                                })
                                .on_click(move |_, _, cx| {
                                    entity_settings.update(cx, |this, cx| {
                                        this.set_active_tab(ActiveTab::Settings, cx);
                                    });
                                })
                                .child(
                                    Icon::new(IconName::Settings)
                                        .small()
                                        .text_color(if settings_active {
                                            p.accent
                                        } else {
                                            p.text_secondary
                                        }),
                                )
                                .when(show_labels, |el| {
                                    el.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_size(px(13.0))
                                            .font_weight(if settings_active {
                                                gpui::FontWeight::MEDIUM
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(if settings_active {
                                                p.text_primary
                                            } else {
                                                p.text_secondary
                                            })
                                            .child(ellipsis_text(s.tab_settings)),
                                    )
                                }),
                        ),
                ),
        )
}

fn mini_meter(label: &'static str, pct: f32, color: Hsla, p: &ThemePalette) -> impl IntoElement {
    let frac = (pct / 100.0).clamp(0.0, 1.0);
    v_flex()
        .gap(px(3.0))
        .child(
            h_flex()
                .justify_between()
                .text_size(px(10.5))
                .child(div().text_color(p.text_muted).child(label))
                .child(
                    div()
                        .font_features(tabular_font_features())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_secondary)
                        .child(format_percent_int(pct)),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(3.5))
                .rounded_full()
                .bg(p.divider)
                .overflow_hidden()
                .child(div().h_full().w(relative(frac)).rounded_full().bg(color)),
        )
}
