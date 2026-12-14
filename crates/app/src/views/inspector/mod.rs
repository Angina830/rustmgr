//! Deep Process Inspector drawer (`General` with PEB & Security Token, `Threads`,
//! `Modules`, `Network`, `Handles`, `Memory`) and `"Who locks this file?"` native dialog.
//!
//! All Win32 / NTAPI / WinVerifyTrust / VirtualQueryEx / Restart Manager operations execute off
//! the UI thread via `cx.background_executor()`, and all single-line truncating labels use
//! [`ellipsis_text`] to stay 100% immune to the GPUI 0.2.2 DirectWrite Cyrillic truncation bug.

mod common;
mod file_lock;
mod handles;
mod memory;
mod modules;
mod network;
mod overview;
mod peb_token;
#[cfg(test)]
mod tests;
mod threads;

use common::render_icon_slot;
pub use file_lock::show_file_lock_dialog;
use handles::render_handles_tab;
use memory::render_memory_tab;
use modules::render_modules_tab;
use network::render_network_tab;
use overview::render_overview_tab;
use threads::render_threads_tab;

use gpui::{Context, IntoElement, Window, div, prelude::*, px};
use gpui_component::scroll::Scrollbar;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use sys_core::process::ProcessInfo;

use crate::app::{InspectorTab, RustMgrApp, ScrollTarget};
use crate::assets::AppIcon;
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::i18n::{Language, tr};
use crate::theme::{ThemePalette, TypeScale};

pub(super) const MAX_RENDERED_ENV_VARS: usize = 200;
pub(super) const THREAD_ROW_HEIGHT: f32 = 82.0;
pub(super) const MODULE_ROW_HEIGHT: f32 = 80.0;
pub(super) const NETWORK_ROW_HEIGHT: f32 = 60.0;
pub(super) const HANDLE_ROW_HEIGHT: f32 = 60.0;
pub(super) const MEMORY_ROW_HEIGHT: f32 = 64.0;

/// Computes responsive full drawer width based on available workspace width (viewport minus sidebar)
/// so the inspector stays roomy on desktop viewports while leaving table space on 900px windows.
#[must_use]
pub fn inspector_target_width(avail_width: f32) -> f32 {
    (avail_width * 0.42).clamp(336.0, 424.0)
}

/// Renders the tabbed Deep Process Inspector right-hand drawer.
pub fn render_process_inspector(
    app: &mut RustMgrApp,
    proc: ProcessInfo,
    full_width: f32,
    p: &ThemePalette,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let icon_img = app.resolve_process_icon(&proc, window);
    let user_lbl = proc.username.clone().unwrap_or_else(|| "—".to_string());
    let active_tab = app.inspector.active_tab;

    let tab_content = match active_tab {
        InspectorTab::Overview => div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                this.handle_smooth_wheel(ScrollTarget::Inspector, ev, window, cx);
            }))
            .child(
                div()
                    .id("inspector-overview-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .map(|mut el| {
                        el.style().restrict_scroll_to_axis = Some(true);
                        el
                    })
                    .track_scroll(&app.inspector_scroll_handle)
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .pl_3()
                            .pr_4()
                            .py_3()
                            .gap_3()
                            .child(render_overview_tab(app, &proc, p, cx)),
                    ),
            )
            .child(Scrollbar::vertical(&app.inspector_scroll_handle))
            .into_any_element(),
        InspectorTab::Threads => render_threads_tab(app, &proc, p, cx).into_any_element(),
        InspectorTab::Modules => render_modules_tab(app, p, cx).into_any_element(),
        InspectorTab::Network => render_network_tab(app, p, cx).into_any_element(),
        InspectorTab::Handles => render_handles_tab(app, p, cx).into_any_element(),
        InspectorTab::Memory => render_memory_tab(app, p, cx).into_any_element(),
    };

    v_flex()
        .id("process-inspector-drawer")
        .w(px(full_width))
        .flex_shrink_0()
        .h_full()
        .bg(p.sidebar_bg)
        .border_l_1()
        .border_color(p.border_subtle)
        .overflow_hidden()
        // Process identity header
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_3()
                .py_3()
                .border_b_1()
                .border_color(p.divider)
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(render_icon_slot(icon_img, p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(TypeScale::body_lg())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(ellipsis_text(proc.display_name().to_string())),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .font_family(p.font_mono)
                                        .text_size(TypeScale::body_sm())
                                        .text_color(p.text_muted)
                                        .child(ellipsis_text(format!(
                                            "PID {} · PPID {} · {}",
                                            proc.pid, proc.parent_pid, user_lbl
                                        ))),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .child(
                            icon_btn(
                                "inspector-refresh",
                                Icon::new(AppIcon::RefreshCw),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.insp_refresh_tip),
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_active_inspector_tab(cx);
                            })),
                        )
                        .child(
                            icon_btn(
                                "inspector-close",
                                Icon::new(IconName::Close),
                                ICON_BTN_COMPACT,
                                false,
                                false,
                                Some(s.insp_close_tip),
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_show_inspector(false, cx);
                            })),
                        ),
                ),
        )
        // Compact segmented tab bar
        .child(render_inspector_tab_bar(active_tab, lang, p, cx))
        // Tab body (Overview uses ScrollHandle; list tabs use virtualized `uniform_list`)
        .child(tab_content)
}

pub(super) fn render_inspector_tab_bar(
    active: InspectorTab,
    lang: Language,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    let tabs: [(InspectorTab, &'static str, &'static str); 6] = [
        (
            InspectorTab::Overview,
            "insp-tab-overview",
            s.insp_tab_overview,
        ),
        (
            InspectorTab::Threads,
            "insp-tab-threads",
            s.insp_tab_threads,
        ),
        (
            InspectorTab::Modules,
            "insp-tab-modules",
            s.insp_tab_modules,
        ),
        (
            InspectorTab::Network,
            "insp-tab-network",
            s.insp_tab_network,
        ),
        (
            InspectorTab::Handles,
            "insp-tab-handles",
            s.insp_tab_handles,
        ),
        (InspectorTab::Memory, "insp-tab-memory", s.insp_tab_memory),
    ];

    h_flex()
        .w_full()
        .flex_shrink_0()
        .px_2()
        .py_1()
        .gap_1()
        .bg(p.header_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        .children(tabs.into_iter().map(|(tab, id, label)| {
            let is_active = tab == active;
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .h(px(26.0))
                .px_1()
                .rounded(p.radius_control)
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .cursor_pointer()
                .bg(if is_active {
                    p.elevated_bg
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if is_active {
                    p.border_strong
                } else {
                    gpui::transparent_black()
                })
                .hover(|st| if is_active { st } else { st.bg(p.row_hover_bg) })
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_inspector_tab(tab, cx);
                }))
                .child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(TypeScale::caption())
                        .font_weight(if is_active {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(if is_active {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .child(ellipsis_text(label)),
                )
        }))
}
