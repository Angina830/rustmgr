use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::startup::StartupEntry;

use crate::app::{RustMgrApp, ScrollTarget};
use crate::assets::AppIcon;
use crate::components::controls::{ButtonTone, CONTROL_HEIGHT, action_btn, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{startup_source_label, tr};
use crate::theme::TypeScale;

use super::common::*;
use super::*;

/// Filters startup entries by search query for both `Startup apps` view and keyboard nav.
#[must_use]
pub(crate) fn filtered_startup_entries(
    entries: Option<&[StartupEntry]>,
    query: &str,
) -> Vec<StartupEntry> {
    let q = query.trim().to_ascii_lowercase();
    entries
        .unwrap_or(&[])
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.name.to_ascii_lowercase().contains(&q)
                || e.publisher.to_ascii_lowercase().contains(&q)
                || e.command.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

/// Renders the Startup apps tab (`Автозагрузка`) with live Enable / Disable controls.
pub fn render_startup_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let entries = filtered_startup_entries(
        app.startup_entries.as_deref(),
        app.extra_search_query.as_ref(),
    );

    let total_count = entries.len();
    let selected_entry = app
        .selected_startup_key
        .as_ref()
        .and_then(|(src, nm)| entries.iter().find(|e| e.source == *src && e.name == *nm))
        .cloned();

    let actions = h_flex()
        .items_center()
        .gap_1()
        .when_some(selected_entry.clone(), |el, sel| {
            let toggle_label = if sel.enabled {
                s.startup_disable
            } else {
                s.startup_enable
            };
            let sel_toggle = sel.clone();
            let sel_open = sel.clone();
            el.child(
                action_btn(
                    "startup-toggle-btn",
                    if sel.enabled {
                        ButtonTone::Warning
                    } else {
                        ButtonTone::Primary
                    },
                    None,
                    Some(toggle_label),
                    false,
                    CONTROL_HEIGHT,
                    None,
                    &p,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.action_toggle_startup(sel_toggle.clone(), window, cx);
                })),
            )
            .when_some(sel_open.exe_path.clone(), |el2, path| {
                let nm = sel_open.name.clone();
                el2.child(
                    icon_btn(
                        "startup-open-loc",
                        Icon::new(IconName::FolderOpen),
                        CONTROL_HEIGHT,
                        false,
                        true,
                        Some(s.ctx_open_location),
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_open_location(Some(path.clone()), nm.clone(), window, cx);
                    })),
                )
            })
        })
        .child(
            action_btn(
                "startup-refresh-btn",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::RefreshCw)),
                Some(s.refresh),
                false,
                CONTROL_HEIGHT,
                None,
                &p,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_startup_entries(cx);
            })),
        )
        .into_any_element();

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_startup,
            s.startup_subtitle,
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
                .child(plain_hdr(s.startup_name, None, false, &p))
                .child(plain_hdr(s.startup_publisher, Some(160.0), false, &p))
                .child(plain_hdr(s.startup_status, Some(104.0), false, &p))
                .child(plain_hdr(s.startup_source, Some(146.0), false, &p))
                .child(plain_hdr(s.startup_command, Some(220.0), false, &p))
                .child(div().w(px(96.0)).flex_shrink_0()),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Startup, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "startup-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let pal = &this.palette;
                            let lang = this.prefs.language;
                            let s = tr(lang);
                            range
                                .map(|idx| {
                                    let entry = &entries[idx];
                                    let is_sel = this.selected_startup_key.as_ref().is_some_and(
                                        |(src, nm)| *src == entry.source && nm == &entry.name,
                                    );
                                    let sel_src = entry.source;
                                    let sel_name = entry.name.clone();
                                    let toggle_entry = entry.clone();
                                    let row_bg = if is_sel {
                                        pal.row_selected_bg
                                    } else if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };
                                    h_flex()
                                        .id(("st-row", idx))
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pr(px(SCROLLBAR_GUTTER))
                                        .items_center()
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(pal.divider.alpha(0.5))
                                        .cursor_pointer()
                                        .hover(
                                            |st| if is_sel { st } else { st.bg(pal.row_hover_bg) },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_startup_key =
                                                Some((sel_src, sel_name.clone()));
                                            cx.notify();
                                        }))
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w(px(180.0))
                                                .px_2()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    Icon::new(AppIcon::Rocket)
                                                        .xsmall()
                                                        .flex_shrink_0()
                                                        .text_color(if entry.enabled {
                                                            pal.accent
                                                        } else {
                                                            pal.text_muted
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(TypeScale::body_lg())
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(entry.name.clone())),
                                                ),
                                        )
                                        .child(text_cell(
                                            160.0,
                                            if entry.publisher.is_empty() {
                                                "—".to_string()
                                            } else {
                                                entry.publisher.clone()
                                            },
                                            pal.text_secondary,
                                        ))
                                        .child(
                                            h_flex()
                                                .w(px(104.0))
                                                .flex_shrink_0()
                                                .h_full()
                                                .px_2()
                                                .items_center()
                                                .child(status_pill(
                                                    ("st-status", idx),
                                                    if entry.enabled {
                                                        s.startup_enabled
                                                    } else {
                                                        s.startup_disabled
                                                    },
                                                    entry.enabled,
                                                    pal,
                                                )),
                                        )
                                        .child(text_cell(
                                            146.0,
                                            startup_source_label(entry.source, lang).to_string(),
                                            pal.text_muted,
                                        ))
                                        .child(text_cell(
                                            220.0,
                                            entry.command.clone(),
                                            pal.text_muted,
                                        ))
                                        .child(
                                            h_flex()
                                                .w(px(96.0))
                                                .flex_shrink_0()
                                                .px_2()
                                                .justify_end()
                                                .child(
                                                    action_btn(
                                                        ("st-toggle", idx),
                                                        ButtonTone::Ghost,
                                                        None,
                                                        Some(if entry.enabled {
                                                            s.startup_disable
                                                        } else {
                                                            s.startup_enable
                                                        }),
                                                        false,
                                                        24.0,
                                                        None,
                                                        pal,
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.action_toggle_startup(
                                                                toggle_entry.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                                ),
                                        )
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.startup_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.startup_scroll_handle)),
        )
}

// ============================================================================
// 3. Users
// ============================================================================
