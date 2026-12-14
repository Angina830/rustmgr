//! Grouped Settings workspace with category filter pills (`All`, `Appearance`,
//! `Processes`, `Telemetry`, `System`, `Shortcuts`) and cleanly framed section cards.
//! Houses visual style (`Strict UI` / `Task Manager+`), Dark/Light polarity,
//! Russian/English language switcher, process anchoring, grouping, telemetry speed,
//! Always on top, and native Windows Task Manager recovery.

mod common;
mod preview;
mod shortcuts;
mod system_integration;
#[cfg(test)]
mod tests;

use common::*;
use preview::render_style_preview_card;
use shortcuts::shortcut_row;
pub(crate) use shortcuts::{shortcut_entries, show_shortcuts_dialog};
use system_integration::render_system_integration_card;

use std::time::Duration;

use gpui::{Animation, AnimationExt as _, Context, IntoElement, Window, div, prelude::*, px};
use gpui_component::animation::cubic_bezier;
use gpui_component::divider::Divider;
use gpui_component::scroll::Scrollbar;
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Icon, IconName, h_flex, v_flex};

use crate::app::{RustMgrApp, ScrollTarget, SettingsCategory, UPDATE_SPEEDS_MS};
use crate::assets::AppIcon;
use crate::components::controls::{
    ButtonTone, CONTROL_HEIGHT, SETTINGS_SEGMENT_WIDTH, SegmentedOption, action_btn,
    segmented_control, status_dot_label,
};
use crate::i18n::{Language, tr};
use crate::theme::{ColorMode, ThemeStyle, TypeScale};

/// Computes the uniform card column width and per-style-card width inside Settings so every
/// section card aligns edge-to-edge regardless of text length or window size.
pub(super) fn settings_column_widths(viewport_w: f32, sidebar_w: f32) -> (f32, f32) {
    let content_area_w = (viewport_w - sidebar_w).max(380.0);
    // 24px left padding + 24px right padding (scrollbar clearance) = 48px.
    let column_w = (content_area_w - 48.0).clamp(320.0, 740.0).floor();
    // Inside `Appearance` card: 32px horizontal padding (`p_4`) + 12px gap (`gap_3`) = 44px.
    let style_card_w = ((column_w - 44.0) * 0.5).floor().max(130.0);
    (column_w, style_card_w)
}

/// Responsive column count for the Shortcuts card so narrow High-DPI (200%) panes
/// never crush Russian shortcut descriptions against keycap badges.
#[must_use]
pub(super) fn shortcuts_grid_cols(column_w: f32) -> u16 {
    if column_w >= 540.0 { 2 } else { 1 }
}

/// Whether wide action rows (such as Escape Hatch with `(Ctrl+Shift+M)` button) should
/// stack vertically beneath their description on narrow High-DPI viewports.
#[must_use]
pub(super) fn stack_wide_setting_row(column_w: f32) -> bool {
    column_w < 600.0
}

/// Renders the categorized Settings workspace.
pub fn render_settings_view(
    app: &RustMgrApp,
    window: &Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = &app.palette;
    let lang = app.prefs.language;
    let s = tr(lang);
    let cat = app.settings_category;
    let (column_w, style_card_w) = settings_column_widths(
        f32::from(window.viewport_size().width),
        app.animated_sidebar_width(),
    );

    let entity_cat = cx.entity();
    let entity_style = cx.entity();
    let entity_mode_dark = cx.entity();
    let entity_mode_light = cx.entity();
    let entity_lang_en = cx.entity();
    let entity_lang_ru = cx.entity();
    let entity_keep = cx.entity();
    let entity_group = cx.entity();
    let entity_inspector = cx.entity();
    let entity_split = cx.entity();
    let entity_less = cx.entity();
    let entity_lifecycle = cx.entity();
    let entity_reset_cols = cx.entity();
    let entity_reset_vis = cx.entity();
    let entity_speed = cx.entity();
    let entity_pause = cx.entity();
    let entity_eco_charts = cx.entity();
    let entity_topmost = cx.entity();
    let entity_sidebar = cx.entity();
    let entity_tray = cx.entity();
    let entity_min_tray = cx.entity();
    let entity_remember = cx.entity();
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
        .relative()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .bg(p.panel_bg)
        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
            this.handle_smooth_wheel(ScrollTarget::Settings, ev, window, cx);
        }))
        .child(
            div()
                .id("settings-scroll-container")
                .size_full()
                .min_w_0()
                .overflow_y_scroll()
                .map(|mut el| {
                    el.style().restrict_scroll_to_axis = Some(true);
                    el
                })
                .track_scroll(&app.settings_scroll_handle)
                .child(
                    div().w_full().pl_6().pr_6().pt_6().pb_12().child(
                        v_flex()
                            .w(px(column_w))
                            .mx_auto()
                            .gap_4()
                            // Header + category filter bar
                            .child(
                                v_flex()
                                    .w(px(column_w))
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(TypeScale::display())
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(p.text_primary)
                                                    .child(s.tab_settings),
                                            )
                                            .child(
                                                div()
                                                    .text_size(TypeScale::body())
                                                    .text_color(p.text_muted)
                                                    .child(s.settings_subtitle),
                                            ),
                                    )
                                    .child(segmented_control(
                                        "settings-cat-tabs",
                                        vec![
                                            SegmentedOption::new(s.settings_cat_all),
                                            SegmentedOption::new(s.settings_cat_appearance),
                                            SegmentedOption::new(s.settings_cat_processes),
                                            SegmentedOption::new(s.settings_cat_telemetry),
                                            SegmentedOption::new(s.settings_cat_system),
                                            SegmentedOption::new(s.settings_cat_shortcuts),
                                        ],
                                        cat_idx,
                                        None,
                                        true,
                                        true,
                                        false,
                                        p,
                                        move |idx, _, cx| {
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
                                                this.reset_scroll_to_top(ScrollTarget::Settings);
                                                if matches!(
                                                    next,
                                                    SettingsCategory::All
                                                        | SettingsCategory::System
                                                ) {
                                                    this.refresh_system_integration_status(cx);
                                                }
                                                cx.notify();
                                            });
                                        },
                                    )),
                            )
                            // Group 1: Appearance & Language
                            .when(show(SettingsCategory::Appearance), |el| {
                                el.child(
                                    settings_group_card(
                                        s.settings_cat_appearance,
                                        s.settings_group_appearance_desc,
                                        Icon::new(IconName::Palette),
                                        column_w,
                                        p,
                                    )
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .flex_shrink_0()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .text_size(TypeScale::body_lg())
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(p.text_primary)
                                                    .child(s.settings_visual_style),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .w_full()
                                                    .min_w_0()
                                                    .gap_3()
                                                    .children(ThemeStyle::ALL.into_iter().map(
                                                        |style| {
                                                            render_style_preview_card(
                                                                app,
                                                                style,
                                                                style_card_w,
                                                                p,
                                                                entity_style.clone(),
                                                            )
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_color_mode,
                                        s.settings_color_mode_desc,
                                        p,
                                        segmented_control(
                                            "settings-mode",
                                            vec![
                                                SegmentedOption::new(s.mode_dark)
                                                    .with_icon(Icon::new(IconName::Moon)),
                                                SegmentedOption::new(s.mode_light)
                                                    .with_icon(Icon::new(IconName::Sun)),
                                            ],
                                            usize::from(!is_dark),
                                            Some(SETTINGS_SEGMENT_WIDTH),
                                            false,
                                            true,
                                            true,
                                            p,
                                            move |idx, window, cx| {
                                                let mode = if idx == 0 {
                                                    ColorMode::Dark
                                                } else {
                                                    ColorMode::Light
                                                };
                                                let ent = if idx == 0 {
                                                    entity_mode_dark.clone()
                                                } else {
                                                    entity_mode_light.clone()
                                                };
                                                ent.update(cx, |this, cx| {
                                                    this.set_color_mode(mode, window, cx);
                                                });
                                            },
                                        ),
                                    ))
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_language,
                                        s.settings_language_desc,
                                        p,
                                        segmented_control(
                                            "settings-lang",
                                            vec![
                                                SegmentedOption::new(Language::En.label())
                                                    .with_icon(Icon::new(AppIcon::Globe)),
                                                SegmentedOption::new(Language::Ru.label())
                                                    .with_icon(Icon::new(AppIcon::Globe)),
                                            ],
                                            usize::from(lang == Language::Ru),
                                            Some(SETTINGS_SEGMENT_WIDTH),
                                            false,
                                            true,
                                            true,
                                            p,
                                            move |idx, window, cx| {
                                                let next = if idx == 0 {
                                                    Language::En
                                                } else {
                                                    Language::Ru
                                                };
                                                let ent = if idx == 0 {
                                                    entity_lang_en.clone()
                                                } else {
                                                    entity_lang_ru.clone()
                                                };
                                                ent.update(cx, |this, cx| {
                                                    this.set_language(next, window, cx);
                                                });
                                            },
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
                                        column_w,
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
                                        s.settings_split_view,
                                        s.settings_split_view_desc,
                                        p,
                                        Switch::new("settings-split-view-switch")
                                            .checked(app.prefs.split_view)
                                            .on_click(move |&checked, window, cx| {
                                                entity_split.update(cx, |this, cx| {
                                                    this.set_split_view(checked, window, cx);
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
                                        s.settings_highlight_lifecycle,
                                        s.settings_highlight_lifecycle_desc,
                                        p,
                                        Switch::new("settings-highlight-lifecycle")
                                            .checked(app.prefs.highlight_process_lifecycle)
                                            .on_click(move |&checked, _, cx| {
                                                entity_lifecycle.update(cx, |this, cx| {
                                                    this.set_highlight_process_lifecycle(
                                                        checked, cx,
                                                    );
                                                });
                                            }),
                                    ))
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_reset_columns,
                                        s.settings_reset_columns_desc,
                                        p,
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .when(!app.prefs.visible_columns.all_visible(), |el| {
                                                el.child(
                                                    action_btn(
                                                        "settings-show-all-cols-btn",
                                                        ButtonTone::Outline,
                                                        Some(Icon::new(AppIcon::Columns)),
                                                        Some(s.settings_show_all_columns_btn),
                                                        false,
                                                        CONTROL_HEIGHT,
                                                        None,
                                                        p,
                                                    )
                                                    .on_click(move |_, _, cx| {
                                                        entity_reset_vis.update(cx, |this, cx| {
                                                            this.reset_column_visibility(cx);
                                                        });
                                                    }),
                                                )
                                            })
                                            .child(
                                                action_btn(
                                                    "settings-reset-cols-btn",
                                                    ButtonTone::Outline,
                                                    Some(Icon::new(AppIcon::RefreshCw)),
                                                    Some(s.settings_reset_btn),
                                                    false,
                                                    CONTROL_HEIGHT,
                                                    None,
                                                    p,
                                                )
                                                .on_click(move |_, window, cx| {
                                                    entity_reset_cols.update(cx, |this, cx| {
                                                        this.reset_all_column_widths(window, cx);
                                                    });
                                                }),
                                            ),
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
                                        column_w,
                                        p,
                                    )
                                    .child(setting_row(
                                        s.settings_update_interval,
                                        s.settings_update_interval_desc,
                                        p,
                                        segmented_control(
                                            "settings-poll-speed",
                                            UPDATE_SPEEDS_MS
                                                .iter()
                                                .map(|&(_, label)| SegmentedOption::new(label))
                                                .collect(),
                                            speed_idx,
                                            Some(SETTINGS_SEGMENT_WIDTH),
                                            false,
                                            true,
                                            true,
                                            p,
                                            move |idx, window, cx| {
                                                if let Some(&(ms, _)) = UPDATE_SPEEDS_MS.get(idx) {
                                                    entity_speed.update(cx, |this, cx| {
                                                        this.set_poll_interval(ms, window, cx);
                                                    });
                                                }
                                            },
                                        ),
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
                                    ))
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_eco_charts_1fps,
                                        s.settings_eco_charts_1fps_desc,
                                        p,
                                        Switch::new("settings-eco-charts-switch")
                                            .checked(app.prefs.eco_charts_1fps)
                                            .on_click(move |&checked, _, cx| {
                                                entity_eco_charts.update(cx, |this, cx| {
                                                    this.set_eco_charts_1fps(checked, cx);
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
                                        column_w,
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
                                        s.settings_tray_icon,
                                        s.settings_tray_icon_desc,
                                        p,
                                        Switch::new("settings-tray-icon-switch")
                                            .checked(app.prefs.show_tray_icon)
                                            .on_click(move |&checked, window, cx| {
                                                entity_tray.update(cx, |this, cx| {
                                                    this.set_show_tray_icon(checked, window, cx);
                                                });
                                            }),
                                    ))
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_minimize_to_tray,
                                        s.settings_minimize_to_tray_desc,
                                        p,
                                        Switch::new("settings-min-tray-switch")
                                            .disabled(!app.prefs.show_tray_icon)
                                            .checked(app.prefs.minimize_to_tray)
                                            .on_click(move |&checked, _, cx| {
                                                entity_min_tray.update(cx, |this, cx| {
                                                    this.set_minimize_to_tray(checked, cx);
                                                });
                                            }),
                                    ))
                                    .child(Divider::horizontal().color(p.divider))
                                    .child(setting_row(
                                        s.settings_remember_geometry,
                                        s.settings_remember_geometry_desc,
                                        p,
                                        Switch::new("settings-remember-geo-switch")
                                            .checked(app.prefs.remember_window_geometry)
                                            .on_click(move |&checked, _, cx| {
                                                entity_remember.update(cx, |this, cx| {
                                                    this.set_remember_window_geometry(checked, cx);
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
                                            status_dot_label(
                                                "settings-uac-elevated-badge",
                                                s.settings_uac_elevated_badge,
                                                p.eco,
                                                p.text_secondary,
                                                None,
                                                p,
                                            )
                                            .into_any_element()
                                        } else {
                                            let elevating = app.elevation_in_progress;
                                            action_btn(
                                                "settings-uac-elevate-btn",
                                                ButtonTone::Outline,
                                                Some(
                                                    Icon::new(AppIcon::ShieldUac)
                                                        .text_color(p.warning),
                                                ),
                                                Some(s.settings_uac_restart_btn),
                                                elevating,
                                                CONTROL_HEIGHT,
                                                Some(if elevating {
                                                    s.uac_elevating_tip
                                                } else {
                                                    s.uac_elevate_tip
                                                }),
                                                p,
                                            )
                                            .when(!elevating, |el| {
                                                el.on_click(move |_, window, cx| {
                                                    entity_uac.update(cx, |this, cx| {
                                                        this.action_restart_as_admin(window, cx);
                                                    });
                                                })
                                            })
                                            .into_any_element()
                                        },
                                    )),
                                )
                                .child(
                                    render_system_integration_card(
                                        app,
                                        s,
                                        column_w,
                                        p,
                                        entity_integration.clone(),
                                    ),
                                )
                            })
                            // Group 5: Keyboard Shortcuts
                            .when(show(SettingsCategory::Shortcuts), |el| {
                                el.child(
                                    settings_group_card(
                                        s.settings_cat_shortcuts,
                                        s.settings_group_shortcuts_desc,
                                        Icon::new(AppIcon::Terminal),
                                        column_w,
                                        p,
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .grid()
                                            .grid_cols(shortcuts_grid_cols(column_w))
                                            .gap_x_6()
                                            .gap_y_2()
                                            .children(
                                                shortcut_entries(s).into_iter().map(
                                                    |(label, keys)| shortcut_row(label, keys, p),
                                                ),
                                            ),
                                    ),
                                )
                            })
                            .with_animation(
                                ("settings-enter", cat as usize),
                                Animation::new(Duration::from_millis(180))
                                    .with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                                |el, delta| {
                                    el.opacity(0.6 + 0.4 * delta).mt(px((1.0 - delta) * 6.0))
                                },
                            ),
                    ),
                ),
        )
        .child(Scrollbar::vertical(&app.settings_scroll_handle))
}
