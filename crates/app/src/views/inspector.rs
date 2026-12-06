//! Deep Process Inspector drawer (`General` with PEB & Security Token, `Threads`,
//! `Modules`, `Network`, `Handles`) and `"Who locks this file?"` native dialog.
//!
//! All Win32 / NTAPI / WinVerifyTrust / Restart Manager operations execute off the UI thread
//! via `cx.background_executor()`, and all single-line truncating labels use [`ellipsis_text`]
//! to stay 100% immune to the GPUI 0.2.2 DirectWrite Cyrillic truncation bug.

use gpui::{
    App, ClipboardItem, Context, Entity, Hsla, IntoElement, Window, div, img, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::divider::Divider;
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use sys_core::inspector::{
    FileLockerInfo, HandleInfo, HandleScanResult, IntegrityLevel, ModuleInfo, SignatureStatus,
    SocketEntry, TcpState, ThreadInfo, ThreadState,
};
use sys_core::process::{ProcessInfo, ProcessStatus, is_windows_explorer};

use crate::app::{FileLockFinderState, HandleTypeFilter, InspectorTab, LoadState, RustMgrApp};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{
    format_bytes, format_count, format_memory_compact, format_percent, format_rate,
};
use crate::i18n::{
    Language, elevation_type_label, file_lock_source_label, integrity_level_label,
    thread_state_label, tr,
};
use crate::theme::ThemePalette;

const MAX_RENDERED_ENV_VARS: usize = 200;
const MAX_RENDERED_THREADS: usize = 300;
const MAX_RENDERED_MODULES: usize = 400;
const MAX_RENDERED_SOCKETS: usize = 300;
const MAX_RENDERED_HANDLES: usize = 350;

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
    let icon_img = proc
        .metadata
        .as_deref()
        .and_then(|m| m.icon.as_ref())
        .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
    let user_lbl = proc.username.clone().unwrap_or_else(|| "—".to_string());
    let active_tab = app.inspector.active_tab;

    let body = match active_tab {
        InspectorTab::Overview => render_overview_tab(app, &proc, p, cx).into_any_element(),
        InspectorTab::Threads => render_threads_tab(app, &proc, p, cx).into_any_element(),
        InspectorTab::Modules => render_modules_tab(app, p, cx).into_any_element(),
        InspectorTab::Network => render_network_tab(app, p, cx).into_any_element(),
        InspectorTab::Handles => render_handles_tab(app, p, cx).into_any_element(),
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
                .px_3p5()
                .py_2p5()
                .border_b_1()
                .border_color(p.divider)
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .flex_1()
                        .min_w_0()
                        .child(render_icon_slot(icon_img, p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(px(13.0))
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
                                        .text_size(px(11.0))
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
                            Button::new("inspector-refresh")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(AppIcon::RefreshCw))
                                .tooltip(s.insp_refresh_tip)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_active_inspector_tab(cx);
                                })),
                        )
                        .child(
                            Button::new("inspector-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Close))
                                .tooltip(s.insp_close_tip)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_show_inspector(false, cx);
                                })),
                        ),
                ),
        )
        // Compact 5-tab segmented bar (Overview, Threads, Modules, Network, Handles)
        .child(render_inspector_tab_bar(active_tab, lang, p, cx))
        // Scrollable tab content with generous 20px right gutter for scrollbar clearance
        .child(
            div()
                .id(("inspector-scroll", active_tab as usize))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .pl_3p5()
                        .pr(px(20.0))
                        .py_3()
                        .gap_3()
                        .child(body),
                ),
        )
}

fn render_inspector_tab_bar(
    active: InspectorTab,
    lang: Language,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    let tabs: [(InspectorTab, &'static str, &'static str); 5] = [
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
    ];

    h_flex()
        .w_full()
        .flex_shrink_0()
        .px_2p5()
        .py_1p5()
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
                .px_1p5()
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_inspector_tab(tab, cx);
                }))
                .child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(11.0))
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

fn render_overview_tab(
    app: &RustMgrApp,
    proc: &ProcessInfo,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let meta = proc.metadata.as_deref();
    let exe_path = meta.and_then(|m| m.exe_path.clone());
    let exe_str = exe_path
        .as_ref()
        .map(|ep| ep.display().to_string())
        .unwrap_or_else(|| s.insp_protected.to_string());
    let company = meta
        .and_then(|m| m.company_name.as_deref())
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("—")
        .to_string();
    let version = meta
        .and_then(|m| m.file_version.as_deref())
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("—")
        .to_string();
    let gpu_pct = app
        .snapshot
        .gpu
        .per_process_gpu_percent
        .get(&proc.pid)
        .copied()
        .unwrap_or(0.0);
    let is_exp = is_windows_explorer(&proc.name);
    let is_suspended = proc.status == ProcessStatus::Suspended;
    let is_eco = proc.status == ProcessStatus::EfficiencyMode;

    let pid = proc.pid;
    let name_for_kill = proc.name.clone();
    let name_for_tree = proc.name.clone();
    let name_for_aff = proc.name.clone();
    let name_for_loc = proc.name.clone();
    let name_for_susp = proc.name.clone();
    let name_for_eco = proc.name.clone();
    let path_for_copy = exe_str.clone();
    let path_for_open = exe_path.clone();
    let tnum = tabular_font_features();

    let stat_tile = |label: &'static str, value: String, color: Hsla| {
        v_flex()
            .px_2p5()
            .py_2()
            .gap(px(2.0))
            .min_w_0()
            .rounded(p.radius_control)
            .bg(p.surface_bg)
            .border_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.text_muted)
                    .child(label),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_features(tnum.clone())
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(ellipsis_text(value)),
            )
    };

    v_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        // 2x2 Live Vitals Tiles
        .child(
            div()
                .grid()
                .grid_cols(2)
                .gap_2()
                .child(stat_tile(
                    s.col_cpu,
                    format_percent(proc.cpu_percent),
                    p.chart_cpu,
                ))
                .child(stat_tile(
                    s.col_memory,
                    format_memory_compact(proc.memory_private_bytes),
                    p.chart_memory,
                ))
                .child(stat_tile(
                    s.col_disk,
                    format_rate(proc.disk_total_bytes_per_sec()),
                    p.chart_disk,
                ))
                .child(stat_tile(s.col_gpu, format_percent(gpu_pct), p.chart_gpu)),
        )
        // Quick action buttons
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("insp-primary-kill-or-restart")
                                .flex_1()
                                .xsmall()
                                .map(|b| if is_exp { b.primary() } else { b.danger() })
                                .icon(Icon::new(if is_exp {
                                    AppIcon::RefreshCw
                                } else {
                                    AppIcon::Power
                                }))
                                .label(if is_exp {
                                    s.restart_explorer
                                } else {
                                    s.end_task
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if is_exp {
                                        this.action_restart_explorer(pid, window, cx);
                                    } else {
                                        this.action_kill(pid, name_for_kill.clone(), window, cx);
                                    }
                                })),
                        )
                        .when(!is_exp, |el| {
                            el.child(
                                Button::new("insp-kill-tree")
                                    .flex_1()
                                    .outline()
                                    .xsmall()
                                    .icon(Icon::new(AppIcon::ListTree).text_color(p.danger))
                                    .label(s.insp_end_tree)
                                    .tooltip(s.insp_end_tree_tip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.action_kill_tree(
                                            pid,
                                            name_for_tree.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                )
                .child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap_1p5()
                        .child(
                            Button::new("insp-suspend")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(if is_suspended {
                                    AppIcon::Play
                                } else {
                                    AppIcon::Pause
                                }))
                                .label(if is_suspended { s.resume } else { s.pause })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.action_toggle_suspend(
                                        pid,
                                        name_for_susp.clone(),
                                        is_suspended,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("insp-eco")
                                .xsmall()
                                .map(|b| if is_eco { b.primary() } else { b.outline() })
                                .icon(Icon::new(AppIcon::Leaf))
                                .label("EcoQoS")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.action_toggle_eco(
                                        pid,
                                        name_for_eco.clone(),
                                        is_eco,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("insp-affinity")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(AppIcon::Sliders))
                                .label(s.insp_affinity)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_affinity_dialog(
                                        pid,
                                        name_for_aff.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("insp-folder")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(IconName::FolderOpen))
                                .label(s.insp_folder)
                                .disabled(exe_path.is_none())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.action_open_location(
                                        path_for_open.clone(),
                                        name_for_loc.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                ),
        )
        // Security Token card (Phase 3)
        .child(render_token_card(app, p, cx))
        // PEB card (Phase 3: Arch, Command Line, CWD, Environment Variables)
        .child(render_peb_card(app, p, cx))
        // Memory card
        .child(
            inspector_card(p)
                .child(inspector_section_label(s.insp_memory, p))
                .child(kv_row(
                    s.insp_private,
                    format_bytes(proc.memory_private_bytes),
                    p,
                ))
                .child(kv_row(
                    s.insp_working_set,
                    format_bytes(proc.memory_working_set_bytes),
                    p,
                ))
                .child(kv_row(
                    s.insp_peak_ws,
                    format_bytes(proc.memory_peak_working_set_bytes),
                    p,
                ))
                .child(kv_row(
                    s.insp_commit,
                    format_bytes(proc.memory_commit_bytes),
                    p,
                )),
        )
        // Activity card
        .child(
            inspector_card(p)
                .child(inspector_section_label(s.insp_activity, p))
                .child(kv_row(
                    s.insp_total_read,
                    format_bytes(proc.total_read_bytes),
                    p,
                ))
                .child(kv_row(
                    s.insp_total_write,
                    format_bytes(proc.total_write_bytes),
                    p,
                ))
                .child(kv_row(s.col_threads, proc.thread_count.to_string(), p))
                .child(kv_row(
                    s.col_handles,
                    format_count(u64::from(proc.handle_count)),
                    p,
                ))
                .child(kv_row(
                    s.insp_base_priority,
                    proc.base_priority.to_string(),
                    p,
                ))
                .child(kv_row(s.insp_session, proc.session_id.to_string(), p)),
        )
        // Image & Executable path card
        .child(
            inspector_card(p)
                .child(inspector_section_label(s.insp_image, p))
                .child(kv_row(s.insp_publisher, company, p))
                .child(kv_row(s.insp_version, version, p))
                .child(Divider::horizontal().my_1p5().color(p.divider))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.text_muted)
                                .child(s.insp_path),
                        )
                        .child(
                            Button::new("insp-copy-path")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Copy))
                                .tooltip(s.insp_copy_path)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        path_for_copy.clone(),
                                    ));
                                    this.notify_info(
                                        tr(this.prefs.language).notif_copied_path,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .font_family(p.font_mono)
                        .text_size(px(10.5))
                        .text_color(p.text_secondary)
                        .child(exe_str),
                ),
        )
}

fn render_peb_card(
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

fn render_token_card(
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

fn render_threads_tab(
    app: &RustMgrApp,
    proc: &ProcessInfo,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.threads {
        LoadState::Idle | LoadState::Loading => inspector_card(p)
            .child(muted_notice(s.insp_loading, p))
            .into_any_element(),
        LoadState::AccessDenied => inspector_card(p)
            .child(access_denied_notice(
                "insp-threads-uac",
                s.insp_access_denied,
                app,
                p,
                cx,
            ))
            .into_any_element(),
        LoadState::Error(msg) => inspector_card(p)
            .child(muted_notice(msg.clone(), p))
            .into_any_element(),
        LoadState::Loaded(threads) => {
            if threads.is_empty() {
                return inspector_card(p)
                    .child(muted_notice(s.insp_threads_empty, p))
                    .into_any_element();
            }
            let total = threads.len();
            let pid = proc.pid;
            let visible: Vec<ThreadInfo> =
                threads.iter().take(MAX_RENDERED_THREADS).cloned().collect();

            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    h_flex().items_center().justify_between().child(
                        div()
                            .font_features(tnum.clone())
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text_secondary)
                            .child(format!("{total} {}", s.threads_word)),
                    ),
                )
                .when(total > MAX_RENDERED_THREADS, |el| {
                    el.child(muted_notice(
                        format!(
                            "{} {} / {}",
                            s.insp_list_capped,
                            format_count(MAX_RENDERED_THREADS as u64),
                            format_count(total as u64)
                        ),
                        p,
                    ))
                })
                .children(visible.into_iter().map(|th| {
                    let tid = th.tid;
                    let suspended = th.is_suspended();
                    let state_str = if let Some(reason) = th.wait_reason {
                        format!(
                            "{} · {}",
                            thread_state_label(th.state, lang),
                            reason.as_str()
                        )
                    } else {
                        thread_state_label(th.state, lang).to_string()
                    };
                    let (st_fg, st_bg) = if suspended {
                        (p.warning, p.warning_soft)
                    } else if th.state == ThreadState::Running {
                        (p.success, p.eco_soft)
                    } else {
                        (p.text_secondary, p.elevated_bg)
                    };
                    let start_label = th.start_symbol.clone().unwrap_or_else(|| {
                        if th.start_address == 0 {
                            "—".to_string()
                        } else {
                            format!("0x{:016X}", th.start_address)
                        }
                    });
                    let can_act = pid > 4 && pid != std::process::id();

                    v_flex()
                        .w_full()
                        .min_w_0()
                        .px_2p5()
                        .py_2()
                        .gap_1()
                        .rounded(p.radius_control)
                        .bg(p.surface_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family(p.font_mono)
                                                .font_features(tnum.clone())
                                                .text_size(px(11.5))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(p.text_primary)
                                                .child(format!("TID {tid}")),
                                        )
                                        .child(badge_pill_truncating(state_str, st_fg, st_bg, p)),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_features(tnum.clone())
                                        .text_size(px(11.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(if th.cpu_percent >= 0.1 {
                                            p.chart_cpu
                                        } else {
                                            p.text_muted
                                        })
                                        .child(format_percent(th.cpu_percent)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .font_family(p.font_mono)
                                .text_size(px(10.5))
                                .text_color(p.text_secondary)
                                .child(ellipsis_text(start_label)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .font_features(tnum.clone())
                                        .text_size(px(10.5))
                                        .text_color(p.text_muted)
                                        .child(ellipsis_text(format!(
                                            "{} {} ({} {}) · {} {}",
                                            s.insp_thread_prio,
                                            th.priority,
                                            s.insp_thread_base,
                                            th.base_priority,
                                            format_count(u64::from(th.context_switches)),
                                            s.insp_thread_ctx_switches
                                        ))),
                                )
                                .when(can_act, |el| {
                                    el.child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                Button::new(("th-susp", tid as usize))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(Icon::new(if suspended {
                                                        AppIcon::Play
                                                    } else {
                                                        AppIcon::Pause
                                                    }))
                                                    .tooltip(if suspended {
                                                        s.insp_thread_resume
                                                    } else {
                                                        s.insp_thread_suspend
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            if suspended {
                                                                this.action_resume_thread(
                                                                    tid, window, cx,
                                                                );
                                                            } else {
                                                                this.action_suspend_thread(
                                                                    tid, window, cx,
                                                                );
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new(("th-kill", tid as usize))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(
                                                        Icon::new(AppIcon::Power)
                                                            .text_color(p.danger),
                                                    )
                                                    .tooltip(s.insp_thread_terminate)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.action_terminate_thread(
                                                                tid, window, cx,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    )
                                }),
                        )
                }))
                .into_any_element()
        }
    }
}

fn render_modules_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.modules {
        LoadState::Idle | LoadState::Loading => inspector_card(p)
            .child(muted_notice(s.insp_loading, p))
            .into_any_element(),
        LoadState::AccessDenied => inspector_card(p)
            .child(access_denied_notice(
                "insp-modules-uac",
                s.insp_access_denied,
                app,
                p,
                cx,
            ))
            .into_any_element(),
        LoadState::Error(msg) => inspector_card(p)
            .child(muted_notice(msg.clone(), p))
            .into_any_element(),
        LoadState::Loaded(modules) => {
            if modules.is_empty() {
                return inspector_card(p)
                    .child(muted_notice(s.insp_modules_empty, p))
                    .into_any_element();
            }

            let total = modules.len();
            let verified_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Verified { .. }))
                .count();
            let unsigned_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Unsigned))
                .count();
            let verifying = app.inspector.modules_sig_verifying;
            let visible: Vec<ModuleInfo> =
                modules.iter().take(MAX_RENDERED_MODULES).cloned().collect();

            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_features(tnum.clone())
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_secondary)
                                .child(format!("{total} {}", s.insp_modules_word)),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1()
                                .when(verified_cnt > 0, |el| {
                                    el.child(badge_pill(
                                        format!("{verified_cnt} {}", s.insp_sig_verified),
                                        p.success,
                                        p.eco_soft,
                                        p,
                                    ))
                                })
                                .when(unsigned_cnt > 0, |el| {
                                    el.child(badge_pill(
                                        format!("{unsigned_cnt} {}", s.insp_sig_unsigned),
                                        p.warning,
                                        p.warning_soft,
                                        p,
                                    ))
                                })
                                .when(verifying, |el| {
                                    el.child(badge_pill(
                                        s.insp_sig_checking,
                                        p.accent,
                                        p.accent_soft,
                                        p,
                                    ))
                                }),
                        ),
                )
                .when(total > MAX_RENDERED_MODULES, |el| {
                    el.child(muted_notice(
                        format!(
                            "{} {} / {}",
                            s.insp_list_capped,
                            format_count(MAX_RENDERED_MODULES as u64),
                            format_count(total as u64)
                        ),
                        p,
                    ))
                })
                .children(visible.into_iter().enumerate().map(|(idx, m)| {
                    let path_str = m.path.display().to_string();
                    let path_copy = path_str.clone();
                    let path_open = m.path.clone();
                    let mod_name_open = m.name.clone();
                    let (sig_label, sig_fg, sig_bg, signer_detail) = match &m.signature {
                        SignatureStatus::Verified {
                            signer,
                            catalog_signed,
                        } => {
                            let tag = if *catalog_signed {
                                format!("{} ({})", s.insp_sig_verified, s.insp_sig_catalog)
                            } else {
                                s.insp_sig_verified.to_string()
                            };
                            (tag, p.success, p.eco_soft, signer.clone())
                        }
                        SignatureStatus::Unsigned => (
                            s.insp_sig_unsigned.to_string(),
                            p.warning,
                            p.warning_soft,
                            None,
                        ),
                        SignatureStatus::Untrusted { reason } => (
                            s.insp_sig_untrusted.to_string(),
                            p.danger,
                            p.danger.alpha(0.15),
                            Some(reason.clone()),
                        ),
                        SignatureStatus::Pending => (
                            s.insp_sig_checking.to_string(),
                            p.text_muted,
                            p.elevated_bg,
                            None,
                        ),
                        SignatureStatus::Error(err) => (
                            s.insp_sig_error.to_string(),
                            p.text_muted,
                            p.elevated_bg,
                            Some(err.clone()),
                        ),
                    };

                    let meta_line = if let Some(signer) = signer_detail {
                        format!(
                            "0x{:X} · {} · {signer}",
                            m.base_address,
                            format_bytes(m.size_bytes)
                        )
                    } else {
                        format!("0x{:X} · {}", m.base_address, format_bytes(m.size_bytes))
                    };

                    v_flex()
                        .w_full()
                        .min_w_0()
                        .px_2p5()
                        .py_2()
                        .gap(px(3.0))
                        .rounded(p.radius_control)
                        .bg(p.surface_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(ellipsis_text(m.name)),
                                )
                                .child(badge_pill(sig_label, sig_fg, sig_bg, p)),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .font_family(p.font_mono)
                                .font_features(tnum.clone())
                                .text_size(px(10.5))
                                .text_color(p.text_secondary)
                                .child(ellipsis_text(meta_line)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .font_family(p.font_mono)
                                        .text_size(px(10.0))
                                        .text_color(p.text_muted)
                                        .child(ellipsis_text(path_str)),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(2.0))
                                        .child(
                                            Button::new(("mod-copy", idx))
                                                .ghost()
                                                .xsmall()
                                                .icon(Icon::new(IconName::Copy))
                                                .tooltip(s.insp_copy_path)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                path_copy.clone(),
                                                            ),
                                                        );
                                                        this.notify_info(
                                                            tr(this.prefs.language)
                                                                .notif_copied_path,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("mod-open", idx))
                                                .ghost()
                                                .xsmall()
                                                .icon(Icon::new(IconName::FolderOpen))
                                                .tooltip(s.ctx_open_location)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.action_open_location(
                                                            Some(path_open.clone()),
                                                            mod_name_open.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        ),
                                ),
                        )
                }))
                .into_any_element()
        }
    }
}

fn render_network_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.sockets {
        LoadState::Idle | LoadState::Loading => inspector_card(p)
            .child(muted_notice(s.insp_loading, p))
            .into_any_element(),
        LoadState::AccessDenied => inspector_card(p)
            .child(access_denied_notice(
                "insp-network-uac",
                s.insp_access_denied,
                app,
                p,
                cx,
            ))
            .into_any_element(),
        LoadState::Error(msg) => inspector_card(p)
            .child(muted_notice(msg.clone(), p))
            .into_any_element(),
        LoadState::Loaded(sockets) => {
            if sockets.is_empty() {
                return inspector_card(p)
                    .child(muted_notice(s.insp_network_empty, p))
                    .into_any_element();
            }

            let total = sockets.len();
            let visible: Vec<SocketEntry> =
                sockets.iter().take(MAX_RENDERED_SOCKETS).cloned().collect();

            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .font_features(tnum.clone())
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(format!("{total} TCP/UDP")),
                )
                .when(total > MAX_RENDERED_SOCKETS, |el| {
                    el.child(muted_notice(
                        format!(
                            "{} {} / {}",
                            s.insp_list_capped,
                            format_count(MAX_RENDERED_SOCKETS as u64),
                            format_count(total as u64)
                        ),
                        p,
                    ))
                })
                .children(visible.into_iter().enumerate().map(|(idx, sock)| {
                    let local = sock.local_endpoint();
                    let remote = sock.remote_endpoint();
                    let line = format!("{local}  →  {remote}");
                    let copy_val = line.clone();
                    let state_badge = sock.state.map(|st| {
                        let (fg, bg) = match st {
                            TcpState::Listen => (p.success, p.eco_soft),
                            TcpState::Established => (p.accent, p.accent_soft),
                            TcpState::TimeWait | TcpState::CloseWait => (p.warning, p.warning_soft),
                            _ => (p.text_secondary, p.elevated_bg),
                        };
                        (st.as_str(), fg, bg)
                    });

                    v_flex()
                        .w_full()
                        .min_w_0()
                        .px_2p5()
                        .py_2()
                        .gap_1()
                        .rounded(p.radius_control)
                        .bg(p.surface_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(badge_pill(
                                            sock.protocol.as_str(),
                                            p.text_primary,
                                            p.elevated_bg,
                                            p,
                                        ))
                                        .when_some(state_badge, |el, (lbl, fg, bg)| {
                                            el.child(badge_pill(lbl, fg, bg, p))
                                        }),
                                )
                                .child(
                                    Button::new(("sock-copy", idx))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(IconName::Copy))
                                        .tooltip(s.insp_copy_endpoint)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_val.clone(),
                                            ));
                                            this.notify_info(
                                                tr(this.prefs.language).notif_copied_value,
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .font_family(p.font_mono)
                                .font_features(tnum.clone())
                                .text_size(px(11.0))
                                .text_color(p.text_primary)
                                .child(ellipsis_text(line)),
                        )
                }))
                .into_any_element()
        }
    }
}

fn render_handles_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let filter = app.inspector.handle_filter;

    match &app.inspector.handles {
        LoadState::Idle | LoadState::Loading => inspector_card(p)
            .child(muted_notice(s.insp_loading, p))
            .into_any_element(),
        LoadState::AccessDenied => inspector_card(p)
            .child(access_denied_notice(
                "insp-handles-uac",
                s.insp_access_denied,
                app,
                p,
                cx,
            ))
            .into_any_element(),
        LoadState::Error(msg) => inspector_card(p)
            .child(muted_notice(msg.clone(), p))
            .into_any_element(),
        LoadState::Loaded(scan) => {
            render_handles_loaded(app, scan, filter, p, cx).into_any_element()
        }
    }
}

fn render_handles_loaded(
    app: &RustMgrApp,
    scan: &HandleScanResult,
    filter: HandleTypeFilter,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let tnum = tabular_font_features();

    let filters: [(HandleTypeFilter, &'static str, &'static str); 5] = [
        (HandleTypeFilter::All, "hf-all", s.insp_handles_filter_all),
        (
            HandleTypeFilter::File,
            "hf-file",
            s.insp_handles_filter_files,
        ),
        (HandleTypeFilter::Key, "hf-key", s.insp_handles_filter_keys),
        (
            HandleTypeFilter::Sync,
            "hf-sync",
            s.insp_handles_filter_sync,
        ),
        (
            HandleTypeFilter::Other,
            "hf-other",
            s.insp_handles_filter_other,
        ),
    ];

    let filtered: Vec<&HandleInfo> = scan
        .handles
        .iter()
        .filter(|h| matches_handle_filter(h, filter))
        .collect();
    let shown_count = filtered.len();
    let visible: Vec<HandleInfo> = filtered
        .into_iter()
        .take(MAX_RENDERED_HANDLES)
        .cloned()
        .collect();

    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        // Summary + type filter pills
        .child(
            h_flex().w_full().items_center().justify_between().child(
                div()
                    .font_features(tnum.clone())
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.text_secondary)
                    .child(format!(
                        "{} / {} {}",
                        format_count(shown_count as u64),
                        format_count(scan.total_handles as u64),
                        s.handles_word
                    )),
            ),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .children(filters.into_iter().map(|(f, id, label)| {
                    let active = f == filter;
                    div()
                        .id(id)
                        .flex_1()
                        .min_w_0()
                        .h(px(22.0))
                        .px_1()
                        .rounded(p.radius_control)
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(if active { p.accent_soft } else { p.surface_bg })
                        .border_1()
                        .border_color(if active {
                            p.accent_border
                        } else {
                            p.border_subtle
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector.handle_filter = f;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(10.5))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(if active { p.accent } else { p.text_muted })
                                .child(ellipsis_text(label)),
                        )
                })),
        )
        .when(scan.access_denied, |el| {
            el.child(access_denied_notice(
                "insp-handles-dup-uac",
                s.insp_handles_access_denied,
                app,
                p,
                cx,
            ))
        })
        .when(scan.timed_out_count > 0, |el| {
            el.child(muted_notice(
                format!("{} {}", scan.timed_out_count, s.insp_handles_timed_out),
                p,
            ))
        })
        .when(scan.truncated, |el| {
            el.child(muted_notice(
                format!(
                    "{}: {} / {}",
                    s.insp_handles_truncated,
                    format_count(scan.handles.len() as u64),
                    format_count(scan.total_handles as u64)
                ),
                p,
            ))
        })
        .when(shown_count > MAX_RENDERED_HANDLES, |el| {
            el.child(muted_notice(
                format!(
                    "{} {} / {}",
                    s.insp_list_capped,
                    format_count(MAX_RENDERED_HANDLES as u64),
                    format_count(shown_count as u64)
                ),
                p,
            ))
        })
        .when(visible.is_empty(), |el| {
            el.child(inspector_card(p).child(muted_notice(s.insp_handles_empty, p)))
        })
        .children(visible.into_iter().enumerate().map(|(idx, h)| {
            let (ty_fg, ty_bg) = match h.object_type.as_str() {
                "File" => (p.accent, p.accent_soft),
                "Key" => (p.warning, p.warning_soft),
                "Mutant" | "Event" | "Semaphore" | "Section" => (p.eco, p.eco_soft),
                _ => (p.text_secondary, p.elevated_bg),
            };
            let name_opt = h.name.clone();
            let display_name = if h.timed_out {
                format!("<{}>", s.insp_handles_timed_out)
            } else {
                h.name
                    .clone()
                    .unwrap_or_else(|| s.insp_handles_unnamed.to_string())
            };
            let has_real_name = name_opt.is_some();

            v_flex()
                .w_full()
                .min_w_0()
                .px_2p5()
                .py_1p5()
                .gap(px(2.0))
                .rounded(p.radius_control)
                .bg(p.surface_bg)
                .border_1()
                .border_color(p.border_subtle)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .font_family(p.font_mono)
                                        .font_features(tnum.clone())
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.text_secondary)
                                        .child(format!("0x{:04X}", h.handle_value)),
                                )
                                .child(badge_pill(h.object_type, ty_fg, ty_bg, p)),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .font_family(p.font_mono)
                                        .font_features(tnum.clone())
                                        .text_size(px(9.5))
                                        .text_color(p.text_muted)
                                        .child(format!("0x{:06X}", h.granted_access)),
                                )
                                .when_some(name_opt, |el, n| {
                                    el.child(
                                        Button::new(("hdl-copy", idx))
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::new(IconName::Copy))
                                            .tooltip(s.insp_copy_handle_name)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    n.clone(),
                                                ));
                                                this.notify_info(
                                                    tr(this.prefs.language).notif_copied_value,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .font_family(p.font_mono)
                        .text_size(px(10.5))
                        .text_color(if has_real_name {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .child(ellipsis_text(display_name)),
                )
        }))
}

pub(crate) fn matches_handle_filter(h: &HandleInfo, filter: HandleTypeFilter) -> bool {
    match filter {
        HandleTypeFilter::All => true,
        HandleTypeFilter::File => h.object_type == "File",
        HandleTypeFilter::Key => h.object_type == "Key",
        HandleTypeFilter::Sync => matches!(
            h.object_type.as_str(),
            "Event" | "Mutant" | "Semaphore" | "Section" | "Timer" | "WaitCompletionPacket"
        ),
        HandleTypeFilter::Other => !matches!(
            h.object_type.as_str(),
            "File"
                | "Key"
                | "Event"
                | "Mutant"
                | "Semaphore"
                | "Section"
                | "Timer"
                | "WaitCompletionPacket"
        ),
    }
}

/// Opens the native `"Who locks this file?"` dialog backed by Windows Restart Manager
/// and hang-proof NT handle scanning.
///
/// Never calls `app_entity.read(cx)` inside the dialog builder closure to remain 100% safe
/// against GPUI re-entrant borrows during `Root::render_dialog_layer`.
pub fn show_file_lock_dialog(
    app_entity: Entity<RustMgrApp>,
    path_input: Entity<InputState>,
    state_entity: Entity<FileLockFinderState>,
    palette: ThemePalette,
    lang: Language,
    window: &mut Window,
    cx: &mut App,
) {
    let s = tr(lang);
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = state_entity.read(cx).clone();
        let p = &palette;
        let in_find = path_input.clone();
        let st_find = state_entity.clone();
        let app_find = app_entity.clone();
        let app_row_base = app_entity.clone();
        let st_row_base = state_entity.clone();
        let in_row_base = path_input.clone();

        let results_area: Option<gpui::AnyElement> = if state.scanning {
            Some(
                v_flex()
                    .w_full()
                    .p_3()
                    .rounded(p.radius_control)
                    .bg(p.surface_bg)
                    .border_1()
                    .border_color(p.border_subtle)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.accent)
                            .child(s.dlg_file_lock_scanning),
                    )
                    .into_any_element(),
            )
        } else if let Some(err) = &state.error {
            Some(
                v_flex()
                    .w_full()
                    .p_3()
                    .rounded(p.radius_control)
                    .bg(p.danger.alpha(0.12))
                    .border_1()
                    .border_color(p.danger.alpha(0.35))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.danger)
                            .child(err.clone()),
                    )
                    .into_any_element(),
            )
        } else if let Some(results) = &state.results {
            if results.is_empty() {
                Some(
                    v_flex()
                        .w_full()
                        .p_3()
                        .rounded(p.radius_control)
                        .bg(p.surface_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.text_muted)
                                .child(s.dlg_file_lock_empty),
                        )
                        .into_any_element(),
                )
            } else {
                Some(
                    v_flex()
                        .id("file-lock-results-scroll")
                        .w_full()
                        .max_h(px(280.0))
                        .overflow_y_scrollbar()
                        .child(v_flex().w_full().min_w_0().pr_3().gap_2().children(
                            results.iter().enumerate().map(|(idx, locker)| {
                                render_file_lock_result_row(
                                    idx,
                                    locker,
                                    lang,
                                    p,
                                    app_row_base.clone(),
                                    st_row_base.clone(),
                                    in_row_base.clone(),
                                )
                            }),
                        ))
                        .into_any_element(),
                )
            }
        } else {
            None
        };

        let is_scanning = state.scanning;
        let find_label = s.dlg_file_lock_find;
        let st_close = state_entity.clone();

        dialog
            .title(s.dlg_file_lock_title)
            .width(px(560.0))
            .button_props(DialogButtonProps::default().cancel_text(s.dlg_file_lock_close))
            // Pressing Enter triggers scan via `InputEvent::PressEnter`; return `false` from
            // `on_ok` so `gpui-component`'s default `Confirm` handler never auto-closes the
            // dialog before the user sees the scan results.
            .on_ok(|_, _, _| false)
            .on_close(move |_, _, cx| {
                st_close.update(cx, |st, _| {
                    st.closed = true;
                });
            })
            .footer(move |_, cancel, window, cx| {
                let in_find = in_find.clone();
                let st_find = st_find.clone();
                let app_find = app_find.clone();
                vec![
                    cancel(window, cx),
                    Button::new("file-lock-find-btn")
                        .primary()
                        .disabled(is_scanning)
                        .icon(Icon::new(IconName::Search))
                        .label(find_label)
                        .on_click(move |_, window, cx| {
                            let query_path = in_find.read(cx).value().to_string();
                            app_find.update(cx, |this, cx| {
                                this.run_file_lock_scan(query_path, st_find.clone(), window, cx);
                            });
                        })
                        .into_any_element(),
                ]
            })
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_secondary)
                            .child(s.dlg_file_lock_desc),
                    )
                    // IMPORTANT: Keep `v_flex().gap_3()` WITHOUT `.w_full()` (matching
                    // `show_run_task_dialog`) — placing `.w_full()` on a `Dialog`'s scrollable
                    // child causes `gpui-component` 0.5.1's `Input` `TextElement` horizontal
                    // scroll math to compute a 0px width when the clear button appears.
                    .child(Input::new(&path_input).small().cleanable(true))
                    .when_some(results_area, |el, area| el.child(area)),
            )
    });
}

fn render_file_lock_result_row(
    idx: usize,
    locker: &FileLockerInfo,
    lang: Language,
    p: &ThemePalette,
    app_entity: Entity<RustMgrApp>,
    state_entity: Entity<FileLockFinderState>,
    path_input: Entity<InputState>,
) -> impl IntoElement {
    let s = tr(lang);
    let pid = locker.pid;
    let proc_name = locker.process_name.clone();
    let is_exp = is_windows_explorer(&proc_name);
    let subtitle = locker
        .app_name
        .as_deref()
        .filter(|a| !a.eq_ignore_ascii_case(&locker.process_name))
        .map(|a| format!("PID {pid} · {a}"))
        .unwrap_or_else(|| format!("PID {pid}"));
    let first_handle_path = locker
        .matched_handles
        .first()
        .map(|(hv, hp)| format!("0x{hv:X} · {hp}"));
    let extra_handles = locker.matched_handles.len().saturating_sub(1);
    let app_inspect = app_entity.clone();
    let app_kill = app_entity;
    let name_kill = proc_name.clone();
    let st_inspect = state_entity.clone();
    let can_kill_locker = pid > 4 && pid != std::process::id();

    v_flex()
        .w_full()
        .min_w_0()
        .px_3()
        .py_2()
        .gap_1()
        .rounded(p.radius_control)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.0))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(px(12.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(ellipsis_text(proc_name)),
                                )
                                .child(badge_pill(
                                    file_lock_source_label(locker.source, lang),
                                    p.accent,
                                    p.accent_soft,
                                    p,
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .font_family(p.font_mono)
                                .text_size(px(10.5))
                                .text_color(p.text_muted)
                                .child(ellipsis_text(subtitle)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new(("fl-inspect", idx))
                                .outline()
                                .xsmall()
                                .label(s.dlg_file_lock_inspect)
                                .on_click(move |_, window, cx| {
                                    st_inspect.update(cx, |st, _| {
                                        st.closed = true;
                                    });
                                    window.close_dialog(cx);
                                    app_inspect.update(cx, |this, cx| {
                                        this.inspect_pid_handles(pid, window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new(("fl-kill", idx))
                                .xsmall()
                                .disabled(!can_kill_locker)
                                .map(|b| if is_exp { b.primary() } else { b.danger() })
                                .label(if is_exp {
                                    s.restart_explorer
                                } else {
                                    s.end_task
                                })
                                .on_click(move |_, window, cx| {
                                    let path_again = path_input.read(cx).value().to_string();
                                    let st_clone = state_entity.clone();
                                    app_kill.update(cx, |this, cx| {
                                        this.kill_file_locker_and_rescan(
                                            pid,
                                            name_kill.clone(),
                                            path_again,
                                            st_clone,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                ),
        )
        .when_some(first_handle_path, |el, hp| {
            let line = if extra_handles > 0 {
                format!("{hp} (+{extra_handles})")
            } else {
                hp
            };
            el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(p.font_mono)
                    .text_size(px(10.0))
                    .text_color(p.text_secondary)
                    .child(ellipsis_text(line)),
            )
        })
}

fn inspector_card(p: &ThemePalette) -> gpui::Div {
    v_flex()
        .w_full()
        .min_w_0()
        .px_3()
        .py_2p5()
        .gap(px(2.0))
        .rounded(p.radius_control)
        .bg(p.surface_bg)
        .border_1()
        .border_color(p.border_subtle)
}

fn inspector_section_label(text: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .pb_1()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_secondary)
        .child(text)
}

fn kv_row(label: &'static str, value: String, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .py(px(3.0))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.5))
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .font_features(tabular_font_features())
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p.text_primary)
                .child(ellipsis_text(value)),
        )
}

fn badge_pill(
    label: impl Into<gpui::SharedString>,
    fg: Hsla,
    bg: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded(p.radius_badge)
        .bg(bg)
        .font_features(tabular_font_features())
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.into())
}

/// Truncating badge pill safe for constrained `flex_1` rows (uses [`ellipsis_text`] so long
/// localized labels such as Russian kernel wait reasons never push sibling columns off-screen).
fn badge_pill_truncating(
    label: impl Into<gpui::SharedString>,
    fg: Hsla,
    bg: Hsla,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .px_1p5()
        .py(px(1.0))
        .rounded(p.radius_badge)
        .bg(bg)
        .font_features(tabular_font_features())
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(ellipsis_text(label))
}

fn muted_notice(text: impl Into<gpui::SharedString>, p: &ThemePalette) -> impl IntoElement {
    div()
        .py_1()
        .text_size(px(11.5))
        .text_color(p.text_muted)
        .child(text.into())
}

fn access_denied_notice(
    uac_btn_id: &'static str,
    text: &'static str,
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let show_uac = !app.is_elevated;
    let elevating = app.elevation_in_progress;

    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_2()
        .rounded(p.radius_control)
        .bg(p.warning_soft)
        .border_1()
        .border_color(p.warning.alpha(0.35))
        .child(
            Icon::new(AppIcon::Shield)
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(p.warning),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .text_color(p.text_secondary)
                .child(text),
        )
        .when(show_uac, |el| {
            el.child(
                Button::new(uac_btn_id)
                    .outline()
                    .xsmall()
                    .flex_shrink_0()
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
        })
}

fn integrity_colors(level: IntegrityLevel, p: &ThemePalette) -> (Hsla, Hsla) {
    match level {
        IntegrityLevel::ProtectedProcess => (p.danger, p.danger.alpha(0.15)),
        IntegrityLevel::System => (p.accent, p.accent_soft),
        IntegrityLevel::High => (p.warning, p.warning_soft),
        IntegrityLevel::Medium | IntegrityLevel::MediumPlus => (p.text_primary, p.elevated_bg),
        IntegrityLevel::Low | IntegrityLevel::Untrusted => (p.eco, p.eco_soft),
        IntegrityLevel::Unknown => (p.text_muted, p.elevated_bg),
    }
}

fn render_icon_slot(
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .size(px(18.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(render_img) = icon_img {
            img(render_img)
                .size(px(16.0))
                .rounded(px(2.0))
                .into_any_element()
        } else {
            Icon::new(AppIcon::AppWindow)
                .size(px(14.0))
                .text_color(p.text_muted)
                .into_any_element()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_width_scales_cleanly_across_window_sizes() {
        assert!((inspector_target_width(680.0) - 336.0).abs() < 0.01);
        assert!((inspector_target_width(900.0) - 378.0).abs() < 0.01);
        assert!((inspector_target_width(1030.0) - 424.0).abs() < 0.01);
        assert!((inspector_target_width(1920.0) - 424.0).abs() < 0.01);
    }

    #[test]
    fn handle_type_filter_partitions_object_types_cleanly() {
        let mk = |ty: &str| HandleInfo {
            handle_value: 0x10,
            object_type_index: 1,
            object_type: ty.to_string(),
            granted_access: 0,
            name: None,
            timed_out: false,
        };
        assert!(matches_handle_filter(&mk("File"), HandleTypeFilter::All));
        assert!(matches_handle_filter(&mk("File"), HandleTypeFilter::File));
        assert!(!matches_handle_filter(&mk("File"), HandleTypeFilter::Key));
        assert!(matches_handle_filter(&mk("Key"), HandleTypeFilter::Key));
        assert!(matches_handle_filter(&mk("Mutant"), HandleTypeFilter::Sync));
        assert!(matches_handle_filter(&mk("Event"), HandleTypeFilter::Sync));
        assert!(matches_handle_filter(
            &mk("ALPC Port"),
            HandleTypeFilter::Other
        ));
        assert!(!matches_handle_filter(&mk("File"), HandleTypeFilter::Other));
    }
}
