//! Grouped Settings workspace with category filter pills (`All`, `Appearance`,
//! `Processes`, `Telemetry`, `System`, `Shortcuts`) and cleanly framed section cards.
//! Houses visual style (`Strict UI` / `Task Manager+`), Dark/Light polarity,
//! Russian/English language switcher, process anchoring, grouping, telemetry speed,
//! Always on top, and native Windows Task Manager recovery.

use std::time::Duration;

use gpui::{Animation, AnimationExt as _, Context, Entity, Hsla, IntoElement, div, prelude::*, px};
use gpui_component::animation::cubic_bezier;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::divider::Divider;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::switch::Switch;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::ifeo::{IfeoStatus, parse_debugger_exe};
use sys_core::service_ipc::ServiceState as HelperServiceState;

use crate::app::{HelperServiceOp, RustMgrApp, SettingsCategory, UPDATE_SPEEDS_MS};
use crate::assets::AppIcon;
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{Language, Strings, tr};
use crate::theme::{ColorMode, ThemeId, ThemePalette, ThemeStyle};

/// Renders the categorized Settings workspace.
pub fn render_settings_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = &app.palette;
    let lang = app.prefs.language;
    let s = tr(lang);
    let cat = app.settings_category;

    let entity_cat = cx.entity();
    let entity_style = cx.entity();
    let entity_mode_dark = cx.entity();
    let entity_mode_light = cx.entity();
    let entity_lang_en = cx.entity();
    let entity_lang_ru = cx.entity();
    let entity_keep = cx.entity();
    let entity_group = cx.entity();
    let entity_inspector = cx.entity();
    let entity_less = cx.entity();
    let entity_reset_cols = cx.entity();
    let entity_speed = cx.entity();
    let entity_pause = cx.entity();
    let entity_topmost = cx.entity();
    let entity_sidebar = cx.entity();
    let entity_uac = cx.entity();
    let entity_integration = cx.entity();

    let is_dark = app.prefs.theme.mode == ColorMode::Dark;
    let speed_idx = UPDATE_SPEEDS_MS
        .iter()
        .position(|&(ms, _)| ms == app.prefs.poll_interval_ms)
        .unwrap_or(1);

    let cat_idx = match cat {
        SettingsCategory::All => 0,
        SettingsCategory::Appearance => 1,
        SettingsCategory::Processes => 2,
        SettingsCategory::Telemetry => 3,
        SettingsCategory::System => 4,
        SettingsCategory::Shortcuts => 5,
    };

    let show = |target: SettingsCategory| cat == SettingsCategory::All || cat == target;

    div()
        .id("settings-scroll-container")
        .size_full()
        .overflow_y_scrollbar()
        .bg(p.panel_bg)
        .child(
            v_flex()
                .w_full()
                .max_w(px(780.0))
                .mx_auto()
                .pl_8()
                .pr(px(34.0))
                .pt_6()
                .pb_12()
                .gap_5()
                // Header + category filter bar
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(21.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(s.tab_settings),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.text_muted)
                                        .child(s.settings_subtitle),
                                ),
                        )
                        .child(
                            TabBar::new("settings-cat-tabs")
                                .segmented()
                                .small()
                                .selected_index(cat_idx)
                                .child(Tab::new().label(s.settings_cat_all))
                                .child(Tab::new().label(s.settings_cat_appearance))
                                .child(Tab::new().label(s.settings_cat_processes))
                                .child(Tab::new().label(s.settings_cat_telemetry))
                                .child(Tab::new().label(s.settings_cat_system))
                                .child(Tab::new().label(s.settings_cat_shortcuts))
                                .on_click(move |&idx, _, cx| {
                                    let next = match idx {
                                        1 => SettingsCategory::Appearance,
                                        2 => SettingsCategory::Processes,
                                        3 => SettingsCategory::Telemetry,
                                        4 => SettingsCategory::System,
                                        5 => SettingsCategory::Shortcuts,
                                        _ => SettingsCategory::All,
                                    };
                                    entity_cat.update(cx, |this, cx| {
                                        this.settings_category = next;
                                        if matches!(
                                            next,
                                            SettingsCategory::All | SettingsCategory::System
                                        ) {
                                            this.refresh_system_integration_status(cx);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                // Group 1: Appearance & Language
                .when(show(SettingsCategory::Appearance), |el| {
                    el.child(
                        settings_group_card(
                            s.settings_cat_appearance,
                            s.settings_group_appearance_desc,
                            Icon::new(IconName::Palette),
                            p,
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.text_primary)
                                        .child(s.settings_visual_style),
                                )
                                .child(div().grid().grid_cols(2).gap_3().children(
                                    ThemeStyle::ALL.into_iter().map(|style| {
                                        render_style_preview_card(
                                            app,
                                            style,
                                            p,
                                            entity_style.clone(),
                                        )
                                    }),
                                )),
                        )
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_color_mode,
                            s.settings_color_mode_desc,
                            p,
                            h_flex()
                                .p(px(2.0))
                                .gap_1()
                                .rounded(p.radius_control)
                                .bg(p.input_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .child(
                                    Button::new("settings-mode-dark")
                                        .small()
                                        .icon(Icon::new(IconName::Moon).xsmall())
                                        .label(s.mode_dark)
                                        .map(
                                            |btn| if is_dark { btn.primary() } else { btn.ghost() },
                                        )
                                        .on_click(move |_, window, cx| {
                                            entity_mode_dark.update(cx, |this, cx| {
                                                this.set_color_mode(ColorMode::Dark, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("settings-mode-light")
                                        .small()
                                        .icon(Icon::new(IconName::Sun).xsmall())
                                        .label(s.mode_light)
                                        .map(
                                            |btn| {
                                                if !is_dark { btn.primary() } else { btn.ghost() }
                                            },
                                        )
                                        .on_click(move |_, window, cx| {
                                            entity_mode_light.update(cx, |this, cx| {
                                                this.set_color_mode(ColorMode::Light, window, cx);
                                            });
                                        }),
                                ),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_language,
                            s.settings_language_desc,
                            p,
                            h_flex()
                                .p(px(2.0))
                                .gap_1()
                                .rounded(p.radius_control)
                                .bg(p.input_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .child(
                                    Button::new("settings-lang-en")
                                        .small()
                                        .label(Language::En.label())
                                        .map(|btn| {
                                            if lang == Language::En {
                                                btn.primary()
                                            } else {
                                                btn.ghost()
                                            }
                                        })
                                        .on_click(move |_, window, cx| {
                                            entity_lang_en.update(cx, |this, cx| {
                                                this.set_language(Language::En, window, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("settings-lang-ru")
                                        .small()
                                        .label(Language::Ru.label())
                                        .map(|btn| {
                                            if lang == Language::Ru {
                                                btn.primary()
                                            } else {
                                                btn.ghost()
                                            }
                                        })
                                        .on_click(move |_, window, cx| {
                                            entity_lang_ru.update(cx, |this, cx| {
                                                this.set_language(Language::Ru, window, cx);
                                            });
                                        }),
                                ),
                        )),
                    )
                })
                // Group 2: Processes
                .when(show(SettingsCategory::Processes), |el| {
                    el.child(
                        settings_group_card(
                            s.settings_cat_processes,
                            s.settings_group_processes_desc,
                            Icon::new(AppIcon::Layers),
                            p,
                        )
                        .child(setting_row(
                            s.settings_keep_selected,
                            s.settings_keep_selected_desc,
                            p,
                            Switch::new("settings-keep-selected")
                                .checked(app.prefs.keep_selected_in_place)
                                .on_click(move |&checked, _, cx| {
                                    entity_keep.update(cx, |this, cx| {
                                        this.set_keep_selected_in_place(checked, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.group_by_type,
                            s.settings_group_by_type_desc,
                            p,
                            Switch::new("settings-group-by-type")
                                .checked(app.effective_group_by_type())
                                .on_click(move |&checked, _, cx| {
                                    entity_group.update(cx, |this, cx| {
                                        this.set_group_by_type(checked, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_show_inspector,
                            s.settings_show_inspector_desc,
                            p,
                            Switch::new("settings-inspector-switch")
                                .checked(app.prefs.show_process_inspector)
                                .on_click(move |&checked, _, cx| {
                                    entity_inspector.update(cx, |this, cx| {
                                        this.set_show_inspector(checked, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.less_details,
                            s.settings_less_details_desc,
                            p,
                            Switch::new("settings-less-details")
                                .checked(app.prefs.less_details)
                                .on_click(move |&checked, _, cx| {
                                    entity_less.update(cx, |this, cx| {
                                        this.set_less_details(checked, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_reset_columns,
                            s.settings_reset_columns_desc,
                            p,
                            Button::new("settings-reset-cols-btn")
                                .ghost()
                                .small()
                                .icon(Icon::new(AppIcon::RefreshCw))
                                .label(s.settings_reset_btn)
                                .on_click(move |_, window, cx| {
                                    entity_reset_cols.update(cx, |this, cx| {
                                        this.reset_all_column_widths(window, cx);
                                    });
                                }),
                        )),
                    )
                })
                // Group 3: Telemetry
                .when(show(SettingsCategory::Telemetry), |el| {
                    el.child(
                        settings_group_card(
                            s.settings_cat_telemetry,
                            s.settings_group_telemetry_desc,
                            Icon::new(AppIcon::Activity),
                            p,
                        )
                        .child(setting_row(
                            s.settings_update_interval,
                            s.settings_update_interval_desc,
                            p,
                            TabBar::new("settings-poll-speed")
                                .segmented()
                                .small()
                                .selected_index(speed_idx)
                                .children(
                                    UPDATE_SPEEDS_MS
                                        .iter()
                                        .map(|&(_, label)| Tab::new().label(label)),
                                )
                                .on_click(move |&idx, window, cx| {
                                    if let Some(&(ms, _)) = UPDATE_SPEEDS_MS.get(idx) {
                                        entity_speed.update(cx, |this, cx| {
                                            this.set_poll_interval(ms, window, cx);
                                        });
                                    }
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_pause_updates,
                            s.settings_pause_updates_desc,
                            p,
                            Switch::new("settings-pause-switch")
                                .checked(app.is_paused)
                                .on_click(move |&checked, _, cx| {
                                    entity_pause.update(cx, |this, cx| {
                                        this.set_paused(checked, cx);
                                    });
                                }),
                        )),
                    )
                })
                // Group 4: System & Window
                .when(show(SettingsCategory::System), |el| {
                    el.child(
                        settings_group_card(
                            s.settings_cat_system,
                            s.settings_group_system_desc,
                            Icon::new(AppIcon::Server),
                            p,
                        )
                        .child(setting_row(
                            s.always_on_top,
                            s.settings_always_on_top_desc,
                            p,
                            Switch::new("settings-always-on-top")
                                .checked(app.prefs.always_on_top)
                                .on_click(move |&checked, window, cx| {
                                    entity_topmost.update(cx, |this, cx| {
                                        this.set_always_on_top(checked, window, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_compact_sidebar,
                            s.settings_compact_sidebar_desc,
                            p,
                            Switch::new("settings-sidebar-switch")
                                .checked(app.prefs.sidebar_collapsed)
                                .on_click(move |&checked, _, cx| {
                                    entity_sidebar.update(cx, |this, cx| {
                                        this.set_sidebar_collapsed(checked, cx);
                                    });
                                }),
                        ))
                        .child(Divider::horizontal().color(p.divider))
                        .child(setting_row(
                            s.settings_uac_title,
                            if app.is_elevated {
                                s.settings_uac_elevated_desc
                            } else {
                                s.settings_uac_desc
                            },
                            p,
                            if app.is_elevated {
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(p.radius_control)
                                    .bg(p.eco_soft)
                                    .border_1()
                                    .border_color(p.eco.alpha(0.35))
                                    .child(
                                        Icon::new(AppIcon::ShieldCheck).xsmall().text_color(p.eco),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p.eco)
                                            .whitespace_nowrap()
                                            .child(s.settings_uac_elevated_badge),
                                    )
                                    .into_any_element()
                            } else {
                                let elevating = app.elevation_in_progress;
                                Button::new("settings-uac-elevate-btn")
                                    .outline()
                                    .small()
                                    .disabled(elevating)
                                    .icon(Icon::new(AppIcon::ShieldUac).text_color(p.warning))
                                    .label(s.settings_uac_restart_btn)
                                    .tooltip(if elevating {
                                        s.uac_elevating_tip
                                    } else {
                                        s.uac_elevate_tip
                                    })
                                    .on_click(move |_, window, cx| {
                                        entity_uac.update(cx, |this, cx| {
                                            this.action_restart_as_admin(window, cx);
                                        });
                                    })
                                    .into_any_element()
                            },
                        )),
                    )
                    .child(render_system_integration_card(
                        app,
                        s,
                        p,
                        entity_integration.clone(),
                    ))
                })
                // Group 5: Keyboard Shortcuts
                .when(show(SettingsCategory::Shortcuts), |el| {
                    el.child(
                        settings_group_card(
                            s.settings_cat_shortcuts,
                            s.settings_group_shortcuts_desc,
                            Icon::new(AppIcon::Terminal),
                            p,
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .grid()
                                .grid_cols(2)
                                .gap_x_8()
                                .gap_y_2()
                                .child(shortcut_row(s.sc_search, "Ctrl + F", p))
                                .child(shortcut_row(s.sc_run_task, "Ctrl + N", p))
                                .child(shortcut_row(s.sc_file_lock, "Ctrl + Shift + L", p))
                                .child(shortcut_row(s.sc_uac_elevate, "Ctrl + Shift + U", p))
                                .child(shortcut_row(s.sc_native_taskmgr, "Ctrl + Shift + M", p))
                                .child(shortcut_row(s.sc_always_on_top, "Ctrl + T", p))
                                .child(shortcut_row(s.sc_switch_tabs, "Ctrl + 1..7", p))
                                .child(shortcut_row(s.sc_open_settings, "Ctrl + ,", p))
                                .child(shortcut_row(s.sc_toggle_sidebar, "Ctrl + B", p))
                                .child(shortcut_row(s.sc_pause, "Ctrl + P", p))
                                .child(shortcut_row(s.sc_refresh, "F5", p))
                                .child(shortcut_row(s.sc_kill, "Delete", p))
                                .child(shortcut_row(s.sc_cycle_theme, "Ctrl + Shift + T", p))
                                .child(shortcut_row(s.sc_toggle_mode, "Ctrl + Shift + D", p)),
                        ),
                    )
                })
                .with_animation(
                    ("settings-enter", cat as usize),
                    Animation::new(Duration::from_millis(180))
                        .with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                    |el, delta| el.opacity(0.6 + 0.4 * delta).mt(px((1.0 - delta) * 6.0)),
                ),
        )
}

fn settings_group_card(
    title: &'static str,
    subtitle: &'static str,
    icon: Icon,
    p: &ThemePalette,
) -> gpui::Div {
    v_flex()
        .w_full()
        .p_4()
        .gap_3p5()
        .rounded(p.radius_surface)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .size(px(28.0))
                        .rounded(p.radius_control)
                        .bg(p.accent_soft)
                        .border_1()
                        .border_color(p.accent_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon.xsmall().text_color(p.accent)),
                )
                .child(
                    v_flex()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.text_muted)
                                .child(subtitle),
                        ),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
}

fn render_system_integration_card(
    app: &RustMgrApp,
    s: &'static Strings,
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

    // 1. IFEO Replacement status pill + action controls
    let (ifeo_pill_text, ifeo_pill_tip, ifeo_fg, ifeo_bg, ifeo_border) = match &app.ifeo_status {
        None => (
            s.settings_status_checking.to_string(),
            None,
            p.text_muted,
            p.elevated_bg,
            p.border_subtle,
        ),
        Some(IfeoStatus::EnabledSelf { debugger }) => (
            s.settings_ifeo_status_active.to_string(),
            Some(debugger.clone()),
            p.eco,
            p.eco_soft,
            p.eco.alpha(0.35),
        ),
        Some(IfeoStatus::Disabled) => (
            s.settings_ifeo_status_inactive.to_string(),
            None,
            p.text_secondary,
            p.elevated_bg,
            p.border_subtle,
        ),
        Some(IfeoStatus::EnabledOther { debugger }) => {
            let target_path = parse_debugger_exe(debugger).unwrap_or_else(|| debugger.clone());
            (
                format!("{} {target_path}", s.settings_ifeo_status_other_prefix),
                Some(debugger.clone()),
                p.warning,
                p.warning_soft,
                p.warning.alpha(0.35),
            )
        }
        Some(IfeoStatus::Error(err)) => (
            format!("{}: {err}", s.settings_ifeo_status_error),
            Some(err.clone()),
            p.danger,
            p.danger.alpha(0.14),
            p.danger.alpha(0.35),
        ),
    };

    let ifeo_uac_needed = !elevated && !svc_connected;
    let ifeo_actions = match &app.ifeo_status {
        Some(IfeoStatus::EnabledSelf { .. }) => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-ifeo-disable-btn")
                    .outline()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(if ifeo_uac_needed {
                        AppIcon::ShieldUac
                    } else {
                        AppIcon::Power
                    }))
                    .label(s.settings_ifeo_disable_btn)
                    .on_click(move |_, window, cx| {
                        entity_ifeo_disable.update(cx, |this, cx| {
                            this.action_disable_ifeo(false, window, cx);
                        });
                    }),
            )
            .into_any_element(),
        Some(IfeoStatus::EnabledOther { .. }) => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-ifeo-replace-btn")
                    .primary()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(if ifeo_uac_needed {
                        AppIcon::ShieldUac
                    } else {
                        AppIcon::ShieldCheck
                    }))
                    .label(s.settings_ifeo_replace_btn)
                    .on_click(move |_, window, cx| {
                        entity_ifeo_enable.update(cx, |this, cx| {
                            this.action_enable_ifeo(window, cx);
                        });
                    }),
            )
            .child(
                Button::new("settings-ifeo-restore-btn")
                    .outline()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(AppIcon::RefreshCw))
                    .label(s.settings_ifeo_restore_default_btn)
                    .on_click(move |_, window, cx| {
                        entity_ifeo_force.update(cx, |this, cx| {
                            this.action_disable_ifeo(true, window, cx);
                        });
                    }),
            )
            .into_any_element(),
        Some(IfeoStatus::Disabled | IfeoStatus::Error(_)) | None => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-ifeo-enable-btn")
                    .primary()
                    .small()
                    .disabled(busy || app.ifeo_status.is_none())
                    .icon(Icon::new(if ifeo_uac_needed {
                        AppIcon::ShieldUac
                    } else {
                        AppIcon::ShieldCheck
                    }))
                    .label(s.settings_ifeo_enable_btn)
                    .on_click(move |_, window, cx| {
                        entity_ifeo_enable.update(cx, |this, cx| {
                            this.action_enable_ifeo(window, cx);
                        });
                    }),
            )
            .into_any_element(),
    };

    // 2. Helper Service (`rustmgr-svc`) status pill + action controls
    let svc_info = app.helper_service_info.as_ref();
    let svc_binary_present = svc_info.is_some_and(|i| i.binary_present);
    let svc_missing_binary_path = svc_info
        .filter(|i| !i.binary_present && !i.state.is_installed())
        .and_then(|i| i.binary_path.as_ref())
        .map(|bp| bp.display().to_string());

    let (svc_pill_text, svc_fg, svc_bg, svc_border) = match svc_info {
        None => (
            s.settings_status_checking,
            p.text_muted,
            p.elevated_bg,
            p.border_subtle,
        ),
        Some(info) => match info.state {
            HelperServiceState::Running => (
                s.settings_helper_svc_status_running,
                p.eco,
                p.eco_soft,
                p.eco.alpha(0.35),
            ),
            HelperServiceState::Stopped => (
                s.settings_helper_svc_status_stopped,
                p.warning,
                p.warning_soft,
                p.warning.alpha(0.35),
            ),
            HelperServiceState::StartPending | HelperServiceState::StopPending => (
                s.settings_helper_svc_status_pending,
                p.warning,
                p.warning_soft,
                p.warning.alpha(0.35),
            ),
            HelperServiceState::NotInstalled | HelperServiceState::Unknown(_) => {
                if !info.binary_present {
                    (
                        s.settings_helper_svc_status_no_binary,
                        p.danger,
                        p.danger.alpha(0.14),
                        p.danger.alpha(0.35),
                    )
                } else {
                    (
                        s.settings_helper_svc_status_not_installed,
                        p.text_secondary,
                        p.elevated_bg,
                        p.border_subtle,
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
                Button::new("settings-svc-stop-btn")
                    .outline()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(AppIcon::Pause))
                    .label(s.settings_helper_svc_stop_btn)
                    .on_click(move |_, window, cx| {
                        entity_svc_stop.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Stop, window, cx);
                        });
                    }),
            )
            .child(
                Button::new("settings-svc-uninstall-btn")
                    .ghost()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(AppIcon::Power))
                    .label(s.settings_helper_svc_uninstall_btn)
                    .on_click(move |_, window, cx| {
                        entity_svc_uninstall.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Uninstall, window, cx);
                        });
                    }),
            )
            .into_any_element(),
        Some(HelperServiceState::Stopped) => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-svc-start-btn")
                    .primary()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(if elevated {
                        AppIcon::Play
                    } else {
                        AppIcon::ShieldUac
                    }))
                    .label(s.settings_helper_svc_start_btn)
                    .on_click(move |_, window, cx| {
                        entity_svc_start.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Start, window, cx);
                        });
                    }),
            )
            .child(
                Button::new("settings-svc-uninstall-stopped-btn")
                    .outline()
                    .small()
                    .disabled(busy)
                    .icon(Icon::new(AppIcon::Power))
                    .label(s.settings_helper_svc_uninstall_btn)
                    .on_click(move |_, window, cx| {
                        entity_svc_uninstall.update(cx, |this, cx| {
                            this.action_helper_service(HelperServiceOp::Uninstall, window, cx);
                        });
                    }),
            )
            .into_any_element(),
        Some(HelperServiceState::StartPending | HelperServiceState::StopPending) => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-svc-pending-btn")
                    .outline()
                    .small()
                    .disabled(true)
                    .icon(Icon::new(AppIcon::RefreshCw))
                    .label(s.settings_helper_svc_status_pending),
            )
            .into_any_element(),
        Some(HelperServiceState::NotInstalled | HelperServiceState::Unknown(_)) | None => h_flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("settings-svc-install-btn")
                    .primary()
                    .small()
                    .disabled(busy || !svc_binary_present)
                    .icon(Icon::new(if elevated {
                        AppIcon::Server
                    } else {
                        AppIcon::ShieldUac
                    }))
                    .label(s.settings_helper_svc_install_btn)
                    .on_click(move |_, window, cx| {
                        entity_svc_install.update(cx, |this, cx| {
                            this.action_helper_service(
                                HelperServiceOp::InstallAndStart,
                                window,
                                cx,
                            );
                        });
                    }),
            )
            .into_any_element(),
    };

    v_flex()
        .w_full()
        .p_4()
        .gap_3p5()
        .rounded(p.radius_surface)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        // Card Header with manual status refresh button
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2p5()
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
                                        .xsmall()
                                        .text_color(p.accent),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(s.settings_group_integration_title),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_muted)
                                        .child(s.settings_group_integration_desc),
                                ),
                        ),
                )
                .child(
                    Button::new("settings-integration-refresh")
                        .ghost()
                        .xsmall()
                        .disabled(busy)
                        .icon(Icon::new(AppIcon::RefreshCw))
                        .tooltip(s.settings_integration_refresh_tip)
                        .on_click(move |_, _, cx| {
                            entity_refresh.update(cx, |this, cx| {
                                this.refresh_system_integration_status(cx);
                            });
                        }),
                ),
        )
        .child(Divider::horizontal().color(p.divider))
        // Section A: Replace Task Manager (IFEO)
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(s.settings_ifeo_title),
                        )
                        .child(integration_status_pill(
                            "settings-ifeo-status-pill",
                            ifeo_pill_text,
                            ifeo_pill_tip,
                            ifeo_fg,
                            ifeo_bg,
                            ifeo_border,
                            p,
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.text_muted)
                        .child(s.settings_ifeo_desc),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap_2()
                        .px_2p5()
                        .py_2()
                        .rounded(p.radius_control)
                        .bg(p.panel_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            Icon::new(AppIcon::Shield)
                                .size(px(13.0))
                                .mt(px(1.5))
                                .flex_shrink_0()
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(p.text_secondary)
                                .child(s.settings_ifeo_safety_caption),
                        ),
                )
                .child(div().pt_0p5().child(ifeo_actions)),
        )
        .child(Divider::horizontal().color(p.divider))
        // Section B: Escape Hatch — Native Task Manager
        .child(setting_row(
            s.settings_escape_hatch_title,
            s.settings_escape_hatch_desc,
            p,
            Button::new("settings-open-taskmgr-btn")
                .outline()
                .small()
                .icon(Icon::new(AppIcon::AppWindow))
                .label(s.settings_escape_hatch_btn)
                .on_click(move |_, window, cx| {
                    entity_taskmgr.update(cx, |this, cx| {
                        this.action_launch_native_taskmgr(window, cx);
                    });
                }),
        ))
        .child(Divider::horizontal().color(p.divider))
        // Section C: Optional Helper Service (`rustmgr-svc`)
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(s.settings_helper_svc_title),
                        )
                        .child(integration_status_pill(
                            "settings-svc-status-pill",
                            svc_pill_text.to_string(),
                            None,
                            svc_fg,
                            svc_bg,
                            svc_border,
                            p,
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.text_muted)
                        .child(s.settings_helper_svc_desc),
                )
                .when_some(svc_missing_binary_path, |el, path_str| {
                    el.child(
                        v_flex()
                            .w_full()
                            .gap(px(2.0))
                            .px_2p5()
                            .py_2()
                            .rounded(p.radius_control)
                            .bg(p.panel_bg)
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.text_secondary)
                                    .child(s.settings_helper_svc_no_binary_hint),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .font_family(p.font_mono)
                                    .text_size(px(10.5))
                                    .text_color(p.text_muted)
                                    .child(ellipsis_text(path_str)),
                            ),
                    )
                })
                .child(div().pt_0p5().child(svc_actions)),
        )
}

fn integration_status_pill(
    id: &'static str,
    label: String,
    tooltip_text: Option<String>,
    fg: Hsla,
    bg: Hsla,
    border: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .min_w_0()
        .max_w(px(300.0))
        .overflow_hidden()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py(px(3.0))
        .rounded(p.radius_control)
        .bg(bg)
        .border_1()
        .border_color(border)
        .when_some(tooltip_text, |el, tip| {
            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(fg))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(ellipsis_text(label)),
        )
}

fn render_style_preview_card(
    app: &RustMgrApp,
    style: ThemeStyle,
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
        .p_3()
        .gap_2p5()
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
                .rounded(preview.radius_control)
                .bg(preview.canvas_bg)
                .border_1()
                .border_color(preview.border_strong)
                .overflow_hidden()
                .child(
                    v_flex()
                        .w(px(40.0))
                        .h_full()
                        .p_1p5()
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
                        .gap_1p5()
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
                                        .px_1p5()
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
                .gap(px(2.0))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(active_palette.text_primary)
                                .child(style.label_i18n(lang)),
                        )
                        .when(selected, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .xsmall()
                                    .text_color(active_palette.accent),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(active_palette.text_muted)
                        .child(style.description_i18n(lang)),
                ),
        )
}

fn setting_row(
    title: &'static str,
    subtitle: &'static str,
    p: &ThemePalette,
    control: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_6()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.text_muted)
                        .child(subtitle),
                ),
        )
        .child(div().flex_shrink_0().child(control))
}

fn shortcut_row(action: &'static str, keys: &'static str, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_2()
        .py_1()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(12.0))
                .text_color(p.text_secondary)
                .child(ellipsis_text(action)),
        )
        .child(
            div()
                .flex_shrink_0()
                .px_2()
                .py(px(2.0))
                .rounded(p.radius_badge)
                .bg(p.elevated_bg)
                .border_1()
                .border_color(p.border_subtle)
                .font_family(p.font_mono)
                .text_size(px(11.0))
                .text_color(p.text_secondary)
                .child(keys),
        )
}
