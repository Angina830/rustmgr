use gpui::{Entity, IntoElement, div, prelude::*, px};
use gpui_component::divider::Divider;
use gpui_component::{Icon, h_flex, v_flex};
use sys_core::ifeo::{IfeoStatus, parse_debugger_exe};
use sys_core::service_ipc::ServiceState as HelperServiceState;

use crate::app::{HelperServiceOp, RustMgrApp};
use crate::assets::AppIcon;
use crate::components::controls::{
    ButtonTone, CONTROL_HEIGHT, ICON_BTN_COMPACT, ICON_SIZE, action_btn, icon_btn, status_dot_label,
};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::Strings;
use crate::theme::{ThemePalette, TypeScale};

use super::common::*;
use super::stack_wide_setting_row;

pub(super) fn render_system_integration_card(
    app: &RustMgrApp,
    s: &'static Strings,
    column_w: f32,
    p: &ThemePalette,
    app_entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let busy = app.system_integration_busy;
    let elevated = app.is_elevated;
    let svc_connected = app.service_connected;

    let entity_refresh = app_entity.clone();
    let entity_ifeo_enable = app_entity.clone();
    let entity_ifeo_disable = app_entity.clone();
    let entity_ifeo_force = app_entity.clone();
    let entity_taskmgr = app_entity.clone();
    let entity_svc_install = app_entity.clone();
    let entity_svc_start = app_entity.clone();
    let entity_svc_stop = app_entity.clone();
    let entity_svc_uninstall = app_entity;

    // 1. IFEO Replacement status dot + action controls
    let (ifeo_pill_text, ifeo_pill_tip, ifeo_dot_color) = match &app.ifeo_status {
        None => (s.settings_status_checking.to_string(), None, p.text_muted),
        Some(IfeoStatus::EnabledSelf { debugger }) => (
            s.settings_ifeo_status_active.to_string(),
            Some(debugger.clone()),
            p.eco,
        ),
        Some(IfeoStatus::Disabled) => (
            s.settings_ifeo_status_inactive.to_string(),
            None,
            p.text_muted.alpha(0.65),
        ),
        Some(IfeoStatus::EnabledOther { debugger }) => {
            let target_path = parse_debugger_exe(debugger).unwrap_or_else(|| debugger.clone());
            (
                format!("{} {target_path}", s.settings_ifeo_status_other_prefix),
                Some(debugger.clone()),
                p.warning,
            )
        }
        Some(IfeoStatus::Error(err)) => (
            format!("{}: {err}", s.settings_ifeo_status_error),
            Some(err.clone()),
            p.danger,
        ),
    };

    let ifeo_uac_needed = !elevated && !svc_connected;
    let ifeo_actions = match &app.ifeo_status {
        Some(IfeoStatus::EnabledSelf { .. }) => h_flex()
            .items_center()
            .gap_2()
            .child(
                action_btn(
                    "settings-ifeo-disable-btn",
                    ButtonTone::Outline,
                    Some(Icon::new(if ifeo_uac_needed {
                        AppIcon::ShieldUac
                    } else {
                        AppIcon::Power
                    })),
                    Some(s.settings_ifeo_disable_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_ifeo_disable.update(cx, |this, cx| {
                            this.action_disable_ifeo(false, window, cx);
                        });
                    })
                }),
            )
            .into_any_element(),
        Some(IfeoStatus::EnabledOther { .. }) => h_flex()
            .items_center()
            .gap_2()
            .child(
                action_btn(
                    "settings-ifeo-replace-btn",
                    ButtonTone::Primary,
                    Some(Icon::new(if ifeo_uac_needed {
                        AppIcon::ShieldUac
                    } else {
                        AppIcon::ShieldCheck
                    })),
                    Some(s.settings_ifeo_replace_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_ifeo_enable.update(cx, |this, cx| {
                            this.action_enable_ifeo(window, cx);
                        });
                    })
                }),
            )
            .child(
                action_btn(
                    "settings-ifeo-restore-btn",
                    ButtonTone::Outline,
                    Some(Icon::new(AppIcon::RefreshCw)),
                    Some(s.settings_ifeo_restore_default_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_ifeo_force.update(cx, |this, cx| {
                            this.action_disable_ifeo(true, window, cx);
                        });
                    })
                }),
            )
            .into_any_element(),
        Some(IfeoStatus::Disabled | IfeoStatus::Error(_)) | None => {
            let disabled = busy || app.ifeo_status.is_none();
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    action_btn(
                        "settings-ifeo-enable-btn",
                        ButtonTone::Primary,
                        Some(Icon::new(if ifeo_uac_needed {
                            AppIcon::ShieldUac
                        } else {
                            AppIcon::ShieldCheck
                        })),
                        Some(s.settings_ifeo_enable_btn),
                        disabled,
                        CONTROL_HEIGHT,
                        None,
                        p,
                    )
                    .when(!disabled, |el| {
                        el.on_click(move |_, window, cx| {
                            entity_ifeo_enable.update(cx, |this, cx| {
                                this.action_enable_ifeo(window, cx);
                            });
                        })
                    }),
                )
                .into_any_element()
        }
    };

    // 2. Helper Service (`rustmgr-svc`) status dot + action controls
    let svc_info = app.helper_service_info.as_ref();
    let svc_binary_present = svc_info.is_some_and(|i| i.binary_present);
    let svc_missing_binary_path = svc_info
        .filter(|i| !i.binary_present && !i.state.is_installed())
        .and_then(|i| i.binary_path.as_ref())
        .map(|bp| bp.display().to_string());

    let (svc_pill_text, svc_dot_color) = match svc_info {
        None => (s.settings_status_checking, p.text_muted),
        Some(info) => match info.state {
            HelperServiceState::Running => (s.settings_helper_svc_status_running, p.eco),
            HelperServiceState::Stopped => (s.settings_helper_svc_status_stopped, p.warning),
            HelperServiceState::StartPending | HelperServiceState::StopPending => {
                (s.settings_helper_svc_status_pending, p.warning)
            }
            HelperServiceState::NotInstalled | HelperServiceState::Unknown(_) => {
                if !info.binary_present {
                    (s.settings_helper_svc_status_no_binary, p.danger)
                } else {
                    (
                        s.settings_helper_svc_status_not_installed,
                        p.text_muted.alpha(0.65),
                    )
                }
            }
        },
    };

    let svc_state = svc_info.map(|i| i.state);
    let svc_actions = match svc_state {
        Some(HelperServiceState::Running) => h_flex()
            .items_center()
            .gap_2()
            .child(
                action_btn(
                    "settings-svc-stop-btn",
                    ButtonTone::Outline,
                    Some(Icon::new(AppIcon::Pause)),
                    Some(s.settings_helper_svc_stop_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_svc_stop.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Stop, window, cx);
                        });
                    })
                }),
            )
            .child(
                action_btn(
                    "settings-svc-uninstall-btn",
                    ButtonTone::Outline,
                    Some(Icon::new(AppIcon::Power)),
                    Some(s.settings_helper_svc_uninstall_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_svc_uninstall.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Uninstall, window, cx);
                        });
                    })
                }),
            )
            .into_any_element(),
        Some(HelperServiceState::Stopped) => h_flex()
            .items_center()
            .gap_2()
            .child(
                action_btn(
                    "settings-svc-start-btn",
                    ButtonTone::Primary,
                    Some(Icon::new(if elevated {
                        AppIcon::Play
                    } else {
                        AppIcon::ShieldUac
                    })),
                    Some(s.settings_helper_svc_start_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_svc_start.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Start, window, cx);
                        });
                    })
                }),
            )
            .child(
                action_btn(
                    "settings-svc-uninstall-stopped-btn",
                    ButtonTone::Outline,
                    Some(Icon::new(AppIcon::Power)),
                    Some(s.settings_helper_svc_uninstall_btn),
                    busy,
                    CONTROL_HEIGHT,
                    None,
                    p,
                )
                .when(!busy, |el| {
                    el.on_click(move |_, window, cx| {
                        entity_svc_uninstall.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Uninstall, window, cx);
                        });
                    })
                }),
            )
            .into_any_element(),
        Some(HelperServiceState::StartPending | HelperServiceState::StopPending) => h_flex()
            .items_center()
            .gap_2()
            .child(action_btn(
                "settings-svc-pending-btn",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::RefreshCw)),
                Some(s.settings_helper_svc_status_pending),
                true,
                CONTROL_HEIGHT,
                None,
                p,
            ))
            .into_any_element(),
        Some(HelperServiceState::NotInstalled | HelperServiceState::Unknown(_)) | None => {
            let disabled = busy || !svc_binary_present;
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    action_btn(
                        "settings-svc-install-btn",
                        ButtonTone::Primary,
                        Some(Icon::new(if elevated {
                            AppIcon::Server
                        } else {
                            AppIcon::ShieldUac
                        })),
                        Some(s.settings_helper_svc_install_btn),
                        disabled,
                        CONTROL_HEIGHT,
                        None,
                        p,
                    )
                    .when(!disabled, |el| {
                        el.on_click(move |_, window, cx| {
                            entity_svc_install.update(cx, |this, cx| {
                                this.action_helper_service(
                                    HelperServiceOp::InstallAndStart,
                                    window,
                                    cx,
                                );
                            });
                        })
                    }),
                )
                .into_any_element()
        }
    };

    v_flex()
        .w(px(column_w))
        .min_w_0()
        .flex_shrink_0()
        .p_4()
        .gap_3()
        .rounded(p.radius_surface)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        // Card Header with manual status refresh button
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .size(px(28.0))
                                .flex_shrink_0()
                                .rounded(p.radius_control)
                                .bg(p.accent_soft)
                                .border_1()
                                .border_color(p.accent_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(AppIcon::ShieldCheck)
                                        .size(px(ICON_SIZE))
                                        .text_color(p.accent),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(TypeScale::title())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(s.settings_group_integration_title),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(TypeScale::body_sm())
                                        .text_color(p.text_muted)
                                        .child(s.settings_group_integration_desc),
                                ),
                        ),
                )
                .child(
                    icon_btn(
                        "settings-integration-refresh",
                        Icon::new(AppIcon::RefreshCw),
                        ICON_BTN_COMPACT,
                        false,
                        false,
                        Some(s.settings_integration_refresh_tip),
                        p,
                    )
                    .when(busy, |el| el.opacity(0.45).cursor_default())
                    .when(!busy, |el| {
                        el.on_click(move |_, _, cx| {
                            entity_refresh.update(cx, |this, cx| {
                                this.refresh_system_integration_status(cx);
                            });
                        })
                    }),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
        // Section A: Replace Task Manager (IFEO)
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(TypeScale::body_lg())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(s.settings_ifeo_title),
                        )
                        .child(status_dot_label(
                            "settings-ifeo-status-pill",
                            ifeo_pill_text,
                            ifeo_dot_color,
                            p.text_secondary,
                            ifeo_pill_tip,
                            p,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_muted)
                        .child(s.settings_ifeo_desc),
                )
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(p.radius_control)
                        .bg(p.panel_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            Icon::new(AppIcon::Shield)
                                .size(px(13.0))
                                .mt_1()
                                .flex_shrink_0()
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(TypeScale::body_sm())
                                .text_color(p.text_secondary)
                                .child(s.settings_ifeo_safety_caption),
                        ),
                )
                .child(div().w_full().min_w_0().pt_1().child(ifeo_actions)),
        )
        .child(Divider::horizontal().color(p.divider))
        // Section B: Escape Hatch — Native Task Manager
        .child({
            let open_btn = action_btn(
                "settings-open-taskmgr-btn",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::AppWindow)),
                Some(s.settings_escape_hatch_btn),
                false,
                CONTROL_HEIGHT,
                None,
                p,
            )
            .on_click(move |_, window, cx| {
                entity_taskmgr.update(cx, |this, cx| {
                    this.action_launch_native_taskmgr(window, cx);
                });
            });
            if stack_wide_setting_row(column_w) {
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(TypeScale::body_lg())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .child(s.settings_escape_hatch_title),
                            )
                            .child(
                                div()
                                    .text_size(TypeScale::body_sm())
                                    .text_color(p.text_muted)
                                    .child(s.settings_escape_hatch_desc),
                            ),
                    )
                    .child(div().pt_1().child(open_btn))
                    .into_any_element()
            } else {
                setting_row(
                    s.settings_escape_hatch_title,
                    s.settings_escape_hatch_desc,
                    p,
                    open_btn,
                )
                .into_any_element()
            }
        })
        .child(Divider::horizontal().color(p.divider))
        // Section C: Optional Helper Service (`rustmgr-svc`)
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(TypeScale::body_lg())
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(s.settings_helper_svc_title),
                        )
                        .child(status_dot_label(
                            "settings-svc-status-pill",
                            svc_pill_text,
                            svc_dot_color,
                            p.text_secondary,
                            None,
                            p,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_muted)
                        .child(s.settings_helper_svc_desc),
                )
                .when_some(svc_missing_binary_path, |el, path_str| {
                    el.child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .px_3()
                            .py_2()
                            .rounded(p.radius_control)
                            .bg(p.panel_bg)
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .text_size(TypeScale::body_sm())
                                    .text_color(p.text_secondary)
                                    .child(s.settings_helper_svc_no_binary_hint),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .font_family(p.font_mono)
                                    .text_size(TypeScale::body_sm())
                                    .text_color(p.text_muted)
                                    .child(ellipsis_text(path_str)),
                            ),
                    )
                })
                .child(div().pt_1().child(svc_actions)),
        )
}
