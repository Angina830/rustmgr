use gpui::{ClipboardItem, Context, IntoElement, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::divider::Divider;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::app::{LoadState, RustMgrApp};
use crate::assets::AppIcon;
use crate::components::ellipsis::ellipsis_text;
use crate::format::format_count;
use crate::i18n::{elevation_type_label, integrity_level_label, tr};
use crate::theme::ThemePalette;

use super::MAX_RENDERED_ENV_VARS;
use super::common::*;

pub(super) fn render_peb_card(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let state = &app.inspector.peb;
    let env_expanded = app.inspector.env_expanded;
    let lang = app.prefs.language;
    let s = tr(lang);
    let card = inspector_card(p).child(
        h_flex()
            .items_center()
            .justify_between()
            .pb_1()
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(AppIcon::Terminal)
                            .size(px(12.0))
                            .text_color(p.accent),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text_secondary)
                            .child(s.insp_peb_title),
                    ),
            )
            .when_some(
                match state {
                    LoadState::Loaded(peb) => Some(peb.is_wow64),
                    _ => None,
                },
                |el, is_wow64| {
                    el.child(badge_pill(
                        if is_wow64 {
                            s.insp_arch_wow64
                        } else {
                            s.insp_arch_x64
                        },
                        if is_wow64 {
                            p.warning
                        } else {
                            p.text_secondary
                        },
                        if is_wow64 {
                            p.warning_soft
                        } else {
                            p.elevated_bg
                        },
                        p,
                    ))
                },
            ),
    );

    match state {
        LoadState::Idle | LoadState::Loading => card.child(muted_notice(s.insp_loading, p)),
        LoadState::AccessDenied => card.child(access_denied_notice(
            "insp-peb-uac",
            s.insp_access_denied,
            app,
            p,
            cx,
        )),
        LoadState::Error(msg) => card.child(muted_notice(msg.clone(), p)),
        LoadState::Loaded(peb) => {
            let cmd_str = peb.command_line.clone().unwrap_or_else(|| "—".to_string());
            let cwd_str = peb
                .current_directory
                .clone()
                .unwrap_or_else(|| "—".to_string());
            let cmd_copy = peb.command_line.clone();
            let cwd_copy = peb.current_directory.clone();
            let env_count = peb.environment.len();
            let env_rows: Vec<(String, String)> = if env_expanded {
                peb.environment
                    .iter()
                    .take(MAX_RENDERED_ENV_VARS)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };

            card.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.text_muted)
                            .child(s.insp_cmdline),
                    )
                    .when_some(cmd_copy, |el, cmd| {
                        el.child(
                            Button::new("insp-copy-cmdline")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Copy))
                                .tooltip(s.insp_copy_cmdline)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                                    this.notify_info(
                                        tr(this.prefs.language).notif_copied_value,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("insp-cmdline-scroll")
                    .w_full()
                    .min_w_0()
                    .max_h(px(108.0))
                    .overflow_y_scrollbar()
                    .rounded(p.radius_control)
                    .bg(p.panel_bg)
                    .border_1()
                    .border_color(p.divider)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl_2()
                            .pr_4()
                            .py_1p5()
                            .overflow_hidden()
                            .font_family(p.font_mono)
                            .text_size(px(10.5))
                            .text_color(p.text_secondary)
                            .child(cmd_str),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .pt_1p5()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.text_muted)
                            .child(s.insp_cwd),
                    )
                    .when_some(cwd_copy, |el, cwd| {
                        el.child(
                            Button::new("insp-copy-cwd")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Copy))
                                .tooltip(s.insp_copy_cwd)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(cwd.clone()));
                                    this.notify_info(
                                        tr(this.prefs.language).notif_copied_value,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(p.font_mono)
                    .text_size(px(10.5))
                    .text_color(p.text_secondary)
                    .child(ellipsis_text(cwd_str)),
            )
            .child(Divider::horizontal().my_1p5().color(p.divider))
            .child(
                h_flex()
                    .id("insp-env-toggle")
                    .w_full()
                    .items_center()
                    .justify_between()
                    .py_1()
                    .rounded(p.radius_control)
                    .cursor_pointer()
                    .hover(|st| st.bg(p.row_hover_bg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.inspector.env_expanded = !this.inspector.env_expanded;
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::new(if env_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.0))
                                .text_color(p.text_muted),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .child(s.insp_env_vars),
                            ),
                    )
                    .child(badge_pill(
                        env_count.to_string(),
                        p.text_secondary,
                        p.elevated_bg,
                        p,
                    )),
            )
            .when(env_expanded && !env_rows.is_empty(), |el| {
                el.child(
                    div()
                        .id("insp-env-list")
                        .w_full()
                        .max_h(px(220.0))
                        .overflow_y_scrollbar()
                        .rounded(p.radius_control)
                        .bg(p.panel_bg)
                        .border_1()
                        .border_color(p.divider)
                        .child(
                            v_flex()
                                .w_full()
                                .pl_2()
                                .pr_4()
                                .py_1()
                                .gap(px(2.0))
                                .children(env_rows.into_iter().enumerate().map(|(idx, (k, v))| {
                                    let pair_copy = format!("{k}={v}");
                                    h_flex()
                                        .id(("insp-env-row", idx))
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap_1p5()
                                        .py(px(2.0))
                                        .px_1()
                                        .rounded(px(3.0))
                                        .cursor_pointer()
                                        .hover(|st| st.bg(p.row_hover_bg))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                pair_copy.clone(),
                                            ));
                                            this.notify_info(
                                                tr(this.prefs.language).notif_copied_value,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(px(120.0))
                                                .overflow_hidden()
                                                .font_family(p.font_mono)
                                                .text_size(px(10.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(p.accent)
                                                .child(ellipsis_text(k)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .font_family(p.font_mono)
                                                .text_size(px(10.5))
                                                .text_color(p.text_secondary)
                                                .child(ellipsis_text(v)),
                                        )
                                })),
                        ),
                )
            })
            .when(env_expanded && env_count > MAX_RENDERED_ENV_VARS, |el| {
                el.child(muted_notice(
                    format!(
                        "{} {} / {}",
                        s.insp_list_capped,
                        format_count(MAX_RENDERED_ENV_VARS as u64),
                        format_count(env_count as u64)
                    ),
                    p,
                ))
            })
        }
    }
}

pub(super) fn render_token_card(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let state = &app.inspector.token;
    let privs_expanded = app.inspector.privs_expanded;
    let lang = app.prefs.language;
    let s = tr(lang);
    let card = inspector_card(p).child(
        h_flex()
            .items_center()
            .justify_between()
            .pb_1()
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(AppIcon::Shield)
                            .size(px(12.0))
                            .text_color(p.accent),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text_secondary)
                            .child(s.insp_token_title),
                    ),
            )
            .when_some(
                match state {
                    LoadState::Loaded(tok) => Some(tok.integrity_level),
                    _ => None,
                },
                |el, il| {
                    let (fg, bg) = integrity_colors(il, p);
                    el.child(badge_pill(integrity_level_label(il, lang), fg, bg, p))
                },
            ),
    );

    match state {
        LoadState::Idle | LoadState::Loading => card.child(muted_notice(s.insp_loading, p)),
        LoadState::AccessDenied => card.child(access_denied_notice(
            "insp-token-uac",
            s.insp_access_denied,
            app,
            p,
            cx,
        )),
        LoadState::Error(msg) => card.child(muted_notice(msg.clone(), p)),
        LoadState::Loaded(tok) => {
            let owner = tok.user_name.clone().unwrap_or_else(|| "—".to_string());
            let sid_opt = tok.user_sid.clone();
            let elev_text = format!(
                "{} ({})",
                if tok.is_elevated {
                    s.insp_elevated_yes
                } else {
                    s.insp_elevated_no
                },
                elevation_type_label(tok.elevation_type, lang)
            );
            let app_container_text = if tok.is_app_container {
                s.insp_app_container_yes.to_string()
            } else {
                s.insp_app_container_no.to_string()
            };
            let enabled_privs = tok.privileges.iter().filter(|pr| pr.enabled).count();
            let total_privs = tok.privileges.len();
            let privs_list = if privs_expanded {
                tok.privileges.clone()
            } else {
                Vec::new()
            };

            let integrity_detail = if let Some(rid) = tok.integrity_rid {
                format!(
                    "{} (0x{rid:04X})",
                    integrity_level_label(tok.integrity_level, lang)
                )
            } else {
                integrity_level_label(tok.integrity_level, lang).to_string()
            };

            card.child(kv_row(s.insp_owner, owner, p))
                .child(kv_row(s.insp_integrity, integrity_detail, p))
                .when_some(sid_opt, |el, sid| {
                    let sid_copy = sid.clone();
                    el.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .py(px(2.5))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(p.text_muted)
                                    .child(s.insp_sid),
                            )
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .justify_end()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .font_family(p.font_mono)
                                            .text_size(px(10.5))
                                            .text_color(p.text_secondary)
                                            .child(ellipsis_text(sid)),
                                    )
                                    .child(
                                        Button::new("insp-copy-sid")
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::new(IconName::Copy))
                                            .tooltip(s.insp_copy_sid)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    sid_copy.clone(),
                                                ));
                                                this.notify_info(
                                                    tr(this.prefs.language).notif_copied_value,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
                })
                .child(kv_row(s.insp_elevation, elev_text, p))
                .child(kv_row(s.insp_app_container, app_container_text, p))
                .when_some(tok.app_container_sid.clone(), |el, ac_sid| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .font_family(p.font_mono)
                            .text_size(px(10.0))
                            .text_color(p.text_muted)
                            .child(ellipsis_text(ac_sid)),
                    )
                })
                .child(Divider::horizontal().my_1p5().color(p.divider))
                .child(
                    h_flex()
                        .id("insp-privs-toggle")
                        .w_full()
                        .items_center()
                        .justify_between()
                        .py_1()
                        .rounded(p.radius_control)
                        .cursor_pointer()
                        .hover(|st| st.bg(p.row_hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inspector.privs_expanded = !this.inspector.privs_expanded;
                            cx.notify();
                        }))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    Icon::new(if privs_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px(12.0))
                                    .text_color(p.text_muted),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.text_primary)
                                        .child(s.insp_privileges),
                                ),
                        )
                        .child(badge_pill(
                            format!(
                                "{enabled_privs}/{total_privs} {}",
                                s.insp_privs_enabled_word
                            ),
                            if enabled_privs > 0 {
                                p.accent
                            } else {
                                p.text_muted
                            },
                            if enabled_privs > 0 {
                                p.accent_soft
                            } else {
                                p.elevated_bg
                            },
                            p,
                        )),
                )
                .when(privs_expanded && !privs_list.is_empty(), |el| {
                    el.child(
                        div()
                            .id("insp-privs-list")
                            .w_full()
                            .max_h(px(200.0))
                            .overflow_y_scrollbar()
                            .rounded(p.radius_control)
                            .bg(p.panel_bg)
                            .border_1()
                            .border_color(p.divider)
                            .child(
                                v_flex()
                                    .w_full()
                                    .pl_2()
                                    .pr_4()
                                    .py_1()
                                    .gap(px(2.0))
                                    .children(privs_list.into_iter().map(|pr| {
                                        h_flex()
                                            .w_full()
                                            .min_w_0()
                                            .items_center()
                                            .gap_2()
                                            .py(px(2.0))
                                            .child(
                                                div()
                                                    .size(px(6.0))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .bg(if pr.enabled {
                                                        p.success
                                                    } else {
                                                        p.border_strong
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .font_family(p.font_mono)
                                                    .text_size(px(10.5))
                                                    .text_color(if pr.enabled {
                                                        p.text_primary
                                                    } else {
                                                        p.text_muted
                                                    })
                                                    .child(ellipsis_text(pr.name)),
                                            )
                                    })),
                            ),
                    )
                })
        }
    }
}
