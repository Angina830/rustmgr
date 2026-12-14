use std::cmp::Ordering;
use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, h_flex, v_flex};
use sys_core::services::{ServiceInfo, ServiceState};

use crate::app::{ExportScope, RustMgrApp, ScrollTarget, ServiceFilter};
use crate::assets::AppIcon;
use crate::components::controls::{
    ButtonTone, CONTROL_HEIGHT, SegmentedOption, action_btn, icon_btn, segmented_control,
};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{service_start_type_label, service_state_label, tr};
use crate::theme::TypeScale;

use super::common::*;
use super::*;

/// Renders the Services tab (`Службы`) with filter pills and Start / Stop / Restart controls.
/// Returns filtered, sorted service entries matching the `Services` view & keyboard nav.
#[must_use]
pub(crate) fn sorted_filtered_services(
    services: Option<&[ServiceInfo]>,
    filter: ServiceFilter,
    query: &str,
) -> Vec<ServiceInfo> {
    let q = query.trim().to_ascii_lowercase();
    let mut list: Vec<ServiceInfo> = services
        .unwrap_or(&[])
        .iter()
        .filter(|sv| {
            let state_ok = match filter {
                ServiceFilter::All => true,
                ServiceFilter::Running => sv.state == ServiceState::Running,
                ServiceFilter::Stopped => sv.state == ServiceState::Stopped,
            };
            if !state_ok {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            sv.name.to_ascii_lowercase().contains(&q)
                || sv.display_name.to_ascii_lowercase().contains(&q)
                || sv.pid.is_some_and(|pid| pid.to_string().contains(&q))
        })
        .cloned()
        .collect();

    list.sort_by(|a, b| {
        let state_ord = match (
            a.state == ServiceState::Running,
            b.state == ServiceState::Running,
        ) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => Ordering::Equal,
        };
        state_ord.then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    list
}

pub fn render_services_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let lang = app.prefs.language;
    let s = tr(lang);
    let filter = app.services_filter;
    let services = sorted_filtered_services(
        app.services_list.as_deref(),
        filter,
        app.extra_search_query.as_ref(),
    );

    let total_count = services.len();
    let selected_svc = app
        .selected_service_name
        .as_deref()
        .and_then(|nm| services.iter().find(|sv| sv.name == nm))
        .cloned();

    let filter_idx = match filter {
        ServiceFilter::All => 0,
        ServiceFilter::Running => 1,
        ServiceFilter::Stopped => 2,
    };
    let ent_filter = cx.entity();

    let actions = h_flex()
        .items_center()
        .gap_1()
        .child(segmented_control(
            "services-filter-tabs",
            vec![
                SegmentedOption::new(s.services_filter_all),
                SegmentedOption::new(s.services_filter_running),
                SegmentedOption::new(s.services_filter_stopped),
            ],
            filter_idx,
            None,
            false,
            false,
            false,
            &p,
            move |idx, _, cx| {
                let next = match idx {
                    1 => ServiceFilter::Running,
                    2 => ServiceFilter::Stopped,
                    _ => ServiceFilter::All,
                };
                ent_filter.update(cx, |this, cx| {
                    this.services_filter = next;
                    cx.notify();
                });
            },
        ))
        .when_some(selected_svc, |el, sv| {
            let name_start = sv.name.clone();
            let name_stop = sv.name.clone();
            let name_restart = sv.name.clone();
            let is_running = sv.state == ServiceState::Running;
            let pid_opt = sv.pid;
            el.when(!is_running, |el2| {
                el2.child(
                    action_btn(
                        "svc-start",
                        ButtonTone::Primary,
                        Some(Icon::new(AppIcon::Play)),
                        Some(s.services_start),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_start_service(name_start.clone(), window, cx);
                    })),
                )
            })
            .when(is_running, |el2| {
                el2.child(
                    action_btn(
                        "svc-stop",
                        ButtonTone::Danger,
                        Some(Icon::new(AppIcon::Pause)),
                        Some(s.services_stop),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_stop_service(name_stop.clone(), window, cx);
                    })),
                )
                .child(
                    action_btn(
                        "svc-restart",
                        ButtonTone::Outline,
                        Some(Icon::new(AppIcon::RefreshCw)),
                        Some(s.services_restart),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_restart_service(name_restart.clone(), window, cx);
                    })),
                )
            })
            .when_some(pid_opt, |el2, pid| {
                el2.child(
                    action_btn(
                        "svc-go-details",
                        ButtonTone::Outline,
                        None,
                        Some(s.services_go_details),
                        false,
                        CONTROL_HEIGHT,
                        None,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump_to_details_pid(pid, window, cx);
                    })),
                )
            })
        })
        .child(export_table_button(
            "services-export-btn",
            ExportScope::Services,
            lang,
            &p,
            cx.entity(),
        ))
        .child(
            icon_btn(
                "services-refresh-btn",
                Icon::new(AppIcon::RefreshCw),
                CONTROL_HEIGHT,
                false,
                true,
                Some(s.refresh),
                &p,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_services_list(cx);
            })),
        )
        .into_any_element();

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_services,
            s.services_subtitle,
            total_count,
            app,
            &p,
            actions,
        ))
        .child(
            h_flex()
                .w_full()
                .h(px(30.0))
                .flex_shrink_0()
                .pr(px(SCROLLBAR_GUTTER))
                .bg(p.header_bg)
                .border_b_1()
                .border_color(p.border_subtle)
                .child(plain_hdr(s.services_name, Some(186.0), false, &p))
                .child(plain_hdr(s.col_pid, Some(72.0), true, &p))
                .child(plain_hdr(s.services_display_name, None, false, &p))
                .child(plain_hdr(s.col_status, Some(112.0), false, &p))
                .child(plain_hdr(s.services_start_type, Some(112.0), false, &p)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Services, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "services-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let pal = &this.palette;
                            let lang = this.prefs.language;
                            range
                                .map(|idx| {
                                    let sv = &services[idx];
                                    let is_sel = this.selected_service_name.as_deref()
                                        == Some(sv.name.as_str());
                                    let sv_name = sv.name.clone();
                                    let sv_name_menu = sv.name.clone();
                                    let sv_pid = sv.pid;
                                    let is_running = sv.state == ServiceState::Running;
                                    let ent_menu = cx.entity();
                                    let row_bg = if is_sel {
                                        pal.row_selected_bg
                                    } else if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };

                                    h_flex()
                                        .id(("svc-row", idx))
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pr(px(SCROLLBAR_GUTTER))
                                        .items_center()
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(pal.divider.alpha(0.45))
                                        .cursor_pointer()
                                        .hover(
                                            |st| if is_sel { st } else { st.bg(pal.row_hover_bg) },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_service_name = Some(sv_name.clone());
                                            cx.notify();
                                        }))
                                        .child(
                                            h_flex()
                                                .w(px(186.0))
                                                .flex_shrink_0()
                                                .px_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(TypeScale::body_lg())
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(sv.name.clone())),
                                                ),
                                        )
                                        .child(num_cell(
                                            72.0,
                                            sv.pid
                                                .map(|pid| pid.to_string())
                                                .unwrap_or_else(|| "—".to_string()),
                                            pal.text_muted,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(160.0))
                                                .px_2()
                                                .overflow_hidden()
                                                .text_size(TypeScale::body())
                                                .text_color(pal.text_secondary)
                                                .child(ellipsis_text(sv.display_name.clone())),
                                        )
                                        .child(
                                            h_flex()
                                                .w(px(112.0))
                                                .flex_shrink_0()
                                                .h_full()
                                                .px_2()
                                                .items_center()
                                                .child(status_pill(
                                                    ("svc-status", idx),
                                                    service_state_label(sv.state, lang),
                                                    is_running,
                                                    pal,
                                                )),
                                        )
                                        .child(text_cell(
                                            112.0,
                                            service_start_type_label(sv.start_type, lang)
                                                .to_string(),
                                            pal.text_muted,
                                        ))
                                        .context_menu(move |mut menu, _window, _cx| {
                                            let s = tr(lang);
                                            let e_start = ent_menu.clone();
                                            let e_stop = ent_menu.clone();
                                            let e_restart = ent_menu.clone();
                                            let e_det = ent_menu.clone();
                                            let n1 = sv_name_menu.clone();
                                            let n2 = sv_name_menu.clone();
                                            let n3 = sv_name_menu.clone();
                                            menu = menu.label(sv_name_menu.clone()).separator();
                                            if is_running {
                                                menu = menu
                                                    .item(
                                                        PopupMenuItem::new(s.services_stop)
                                                            .icon(
                                                                Icon::new(AppIcon::Pause)
                                                                    .size(px(13.5))
                                                                    .my_auto()
                                                                    .mr_1(),
                                                            )
                                                            .on_click(move |_, window, cx| {
                                                                e_stop.update(cx, |this, cx| {
                                                                    this.action_stop_service(
                                                                        n2.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                    .item(
                                                        PopupMenuItem::new(s.services_restart)
                                                            .icon(
                                                                Icon::new(AppIcon::RefreshCw)
                                                                    .size(px(13.5))
                                                                    .my_auto()
                                                                    .mr_1(),
                                                            )
                                                            .on_click(move |_, window, cx| {
                                                                e_restart.update(cx, |this, cx| {
                                                                    this.action_restart_service(
                                                                        n3.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    );
                                            } else {
                                                menu = menu.item(
                                                    PopupMenuItem::new(s.services_start)
                                                        .icon(
                                                            Icon::new(AppIcon::Play)
                                                                .size(px(13.5))
                                                                .my_auto()
                                                                .mr_1(),
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            e_start.update(cx, |this, cx| {
                                                                this.action_start_service(
                                                                    n1.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                        }),
                                                );
                                            }
                                            if let Some(pid) = sv_pid {
                                                menu = menu.separator().item(
                                                    PopupMenuItem::new(s.services_go_details)
                                                        .icon(
                                                            Icon::new(AppIcon::List)
                                                                .size(px(13.5))
                                                                .my_auto()
                                                                .mr_1(),
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            e_det.update(cx, |this, cx| {
                                                                this.jump_to_details_pid(
                                                                    pid, window, cx,
                                                                );
                                                            });
                                                        }),
                                                );
                                            }
                                            menu
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.services_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.services_scroll_handle)),
        )
}

// ============================================================================
// Shared helpers for extra tabs
// ============================================================================
