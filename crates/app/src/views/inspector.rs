//! Deep Process Inspector drawer (`General` with PEB & Security Token, `Threads`,
//! `Modules`, `Network`, `Handles`, `Memory`) and `"Who locks this file?"` native dialog.
//!
//! All Win32 / NTAPI / WinVerifyTrust / VirtualQueryEx / Restart Manager operations execute off
//! the UI thread via `cx.background_executor()`, and all single-line truncating labels use
//! [`ellipsis_text`] to stay 100% immune to the GPUI 0.2.2 DirectWrite Cyrillic truncation bug.

use std::ops::Range;

use gpui::{
    App, ClipboardItem, Context, Entity, Hsla, IntoElement, Window, div, img, prelude::*, px,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::divider::Divider;
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use sys_core::inspector::{
    DumpKind, FileLockerInfo, HandleInfo, HandleScanResult, IntegrityLevel, MemoryMapResult,
    MemoryRegionInfo, MemoryRegionState, MemoryRegionType, SignatureStatus, TcpState, ThreadState,
};
use sys_core::process::{ProcessInfo, ProcessStatus, is_windows_explorer};

use crate::app::{
    FileLockFinderState, HandleTypeFilter, InspectorTab, LoadState, MemoryRegionFilter, RustMgrApp,
    ScrollTarget, can_dump_process,
};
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
const THREAD_ROW_HEIGHT: f32 = 82.0;
const MODULE_ROW_HEIGHT: f32 = 80.0;
const NETWORK_ROW_HEIGHT: f32 = 60.0;
const HANDLE_ROW_HEIGHT: f32 = 60.0;
const MEMORY_ROW_HEIGHT: f32 = 64.0;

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
                            .pl_3p5()
                            .pr(px(20.0))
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
        // Compact segmented tab bar
        .child(render_inspector_tab_bar(active_tab, lang, p, cx))
        // Tab body (Overview uses ScrollHandle; list tabs use virtualized `uniform_list`)
        .child(tab_content)
}

fn render_inspector_tab_bar(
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
        .py_1p5()
        .gap(px(2.0))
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
                        .text_size(px(10.5))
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
    let can_dump = can_dump_process(pid);
    let name_for_kill = proc.name.clone();
    let name_for_tree = proc.name.clone();
    let name_for_aff = proc.name.clone();
    let name_for_loc = proc.name.clone();
    let name_for_susp = proc.name.clone();
    let name_for_eco = proc.name.clone();
    let name_for_mini = proc.name.clone();
    let name_for_full = proc.name.clone();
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
                        )
                        .child(
                            Button::new("insp-dump-mini")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(AppIcon::HardDrive))
                                .label(s.insp_dump_mini)
                                .tooltip(s.insp_dump_mini_tip)
                                .disabled(!can_dump)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.action_create_dump(
                                        pid,
                                        name_for_mini.clone(),
                                        DumpKind::Mini,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("insp-dump-full")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(AppIcon::HardDrive))
                                .label(s.insp_dump_full)
                                .tooltip(s.insp_dump_full_tip)
                                .disabled(!can_dump)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.action_create_dump(
                                        pid,
                                        name_for_full.clone(),
                                        DumpKind::Full,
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

fn inspector_padded_state(child: impl IntoElement) -> impl IntoElement {
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .pl_3p5()
        .pr(px(20.0))
        .py_3()
        .child(child)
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
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-threads-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(threads) => {
            if threads.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_threads_empty, p)),
                )
                .into_any_element();
            }
            let total = threads.len();
            let pid = proc.pid;
            let can_act = pid > 4 && pid != std::process::id();

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .pl_3p5()
                        .pr(px(20.0))
                        .pt_3()
                        .pb_2()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_features(tnum.clone())
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_secondary)
                                .child(format!("{total} {}", s.threads_word)),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                            this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
                        }))
                        .child(
                            uniform_list(
                                "insp-threads-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let lang = this.prefs.language;
                                    let s = tr(lang);
                                    let tnum = tabular_font_features();
                                    let LoadState::Loaded(ref list) = this.inspector.threads else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let th = list.get(idx)?;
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
                                                (pal.warning, pal.warning_soft)
                                            } else if th.state == ThreadState::Running {
                                                (pal.success, pal.eco_soft)
                                            } else {
                                                (pal.text_secondary, pal.elevated_bg)
                                            };
                                            let start_label =
                                                th.start_symbol.clone().unwrap_or_else(|| {
                                                    if th.start_address == 0 {
                                                        "—".to_string()
                                                    } else {
                                                        format!("0x{:016X}", th.start_address)
                                                    }
                                                });

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(THREAD_ROW_HEIGHT))
                                                    .pl_3p5()
                                                    .pr(px(20.0))
                                                    .pb_1p5()
                                                    .child(
                                                        v_flex()
                                                            .size_full()
                                                            .min_w_0()
                                                            .justify_between()
                                                            .px_2p5()
                                                            .py_1p5()
                                                            .rounded(pal.radius_control)
                                                            .bg(pal.surface_bg)
                                                            .border_1()
                                                            .border_color(pal.border_subtle)
                                                            .overflow_hidden()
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
                                                                                    .font_family(
                                                                                        pal.font_mono,
                                                                                    )
                                                                                    .font_features(
                                                                                        tnum.clone(),
                                                                                    )
                                                                                    .text_size(px(
                                                                                        11.5,
                                                                                    ))
                                                                                    .font_weight(
                                                                                        gpui::FontWeight::SEMIBOLD,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.text_primary,
                                                                                    )
                                                                                    .child(format!(
                                                                                        "TID {tid}"
                                                                                    )),
                                                                            )
                                                                            .child(
                                                                                badge_pill_truncating(
                                                                                    state_str,
                                                                                    st_fg,
                                                                                    st_bg,
                                                                                    &pal,
                                                                                ),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .font_features(
                                                                                tnum.clone(),
                                                                            )
                                                                            .text_size(px(11.5))
                                                                            .font_weight(
                                                                                gpui::FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                if th.cpu_percent
                                                                                    >= 0.1
                                                                                {
                                                                                    pal.chart_cpu
                                                                                } else {
                                                                                    pal.text_muted
                                                                                },
                                                                            )
                                                                            .child(format_percent(
                                                                                th.cpu_percent,
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .text_size(px(10.5))
                                                                    .text_color(pal.text_secondary)
                                                                    .child(ellipsis_text(
                                                                        start_label,
                                                                    )),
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
                                                                            .font_features(
                                                                                tnum.clone(),
                                                                            )
                                                                            .text_size(px(10.5))
                                                                            .text_color(
                                                                                pal.text_muted,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                format!(
                                                                                    "{} {} ({} {}) · {} {}",
                                                                                    s.insp_thread_prio,
                                                                                    th.priority,
                                                                                    s.insp_thread_base,
                                                                                    th.base_priority,
                                                                                    format_count(
                                                                                        u64::from(
                                                                                            th.context_switches
                                                                                        )
                                                                                    ),
                                                                                    s.insp_thread_ctx_switches
                                                                                ),
                                                                            )),
                                                                    )
                                                                    .when(can_act, |el| {
                                                                        el.child(
                                                                            h_flex()
                                                                                .flex_shrink_0()
                                                                                .items_center()
                                                                                .gap_1()
                                                                                .child(
                                                                                    Button::new((
                                                                                        "th-susp",
                                                                                        tid as usize,
                                                                                    ))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .icon(Icon::new(
                                                                                        if suspended
                                                                                        {
                                                                                            AppIcon::Play
                                                                                        } else {
                                                                                            AppIcon::Pause
                                                                                        },
                                                                                    ))
                                                                                    .tooltip(
                                                                                        if suspended
                                                                                        {
                                                                                            s.insp_thread_resume
                                                                                        } else {
                                                                                            s.insp_thread_suspend
                                                                                        },
                                                                                    )
                                                                                    .on_click(
                                                                                        cx.listener(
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
                                                                                        ),
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    Button::new((
                                                                                        "th-kill",
                                                                                        tid as usize,
                                                                                    ))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .icon(
                                                                                        Icon::new(
                                                                                            AppIcon::Power,
                                                                                        )
                                                                                        .text_color(
                                                                                            pal.danger,
                                                                                        ),
                                                                                    )
                                                                                    .tooltip(
                                                                                        s.insp_thread_terminate,
                                                                                    )
                                                                                    .on_click(
                                                                                        cx.listener(
                                                                                            move |this, _, window, cx| {
                                                                                                this.action_terminate_thread(
                                                                                                    tid, window, cx,
                                                                                                );
                                                                                            },
                                                                                        ),
                                                                                    ),
                                                                                ),
                                                                        )
                                                                    }),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            )
                                        })
                                        .collect::<Vec<gpui::AnyElement>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(app.inspector_list_scroll_handle.clone()),
                        )
                        .child(Scrollbar::vertical(&app.inspector_list_scroll_handle)),
                )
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
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-modules-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(modules) => {
            if modules.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_modules_empty, p)),
                )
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
            let pending_cnt = modules
                .iter()
                .filter(|m| matches!(m.signature, SignatureStatus::Pending))
                .count();
            let verifying = app.inspector.modules_sig_verifying;

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .pl_3p5()
                        .pr(px(20.0))
                        .pt_3()
                        .pb_2()
                        .gap_1p5()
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
                                .when(pending_cnt > 0 || verifying, |el| {
                                    el.child(
                                        Button::new("insp-verify-sigs-btn")
                                            .outline()
                                            .xsmall()
                                            .disabled(verifying)
                                            .icon(Icon::new(AppIcon::ShieldCheck))
                                            .label(if verifying {
                                                s.insp_sig_checking
                                            } else {
                                                s.insp_verify_sigs_btn
                                            })
                                            .tooltip(s.insp_verify_sigs_tip)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.verify_inspector_module_signatures(cx);
                                            })),
                                    )
                                }),
                        )
                        .when(verified_cnt > 0 || unsigned_cnt > 0 || verifying, |el| {
                            el.child(
                                h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .when(verified_cnt > 0, |row| {
                                        row.child(badge_pill(
                                            format!("{verified_cnt} {}", s.insp_sig_verified),
                                            p.success,
                                            p.eco_soft,
                                            p,
                                        ))
                                    })
                                    .when(unsigned_cnt > 0, |row| {
                                        row.child(badge_pill(
                                            format!("{unsigned_cnt} {}", s.insp_sig_unsigned),
                                            p.warning,
                                            p.warning_soft,
                                            p,
                                        ))
                                    })
                                    .when(verifying, |row| {
                                        row.child(badge_pill(
                                            s.insp_sig_checking,
                                            p.accent,
                                            p.accent_soft,
                                            p,
                                        ))
                                    }),
                            )
                        }),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                            this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
                        }))
                        .child(
                            uniform_list(
                                "insp-modules-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let lang = this.prefs.language;
                                    let s = tr(lang);
                                    let tnum = tabular_font_features();
                                    let verifying = this.inspector.modules_sig_verifying;
                                    let LoadState::Loaded(ref list) = this.inspector.modules else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let m = list.get(idx)?;
                                            let path_str = m.path.display().to_string();
                                            let path_copy = path_str.clone();
                                            let path_open = m.path.clone();
                                            let mod_name_open = m.name.clone();
                                            let (sig_label, sig_fg, sig_bg, signer_detail) =
                                                match &m.signature {
                                                    SignatureStatus::Verified {
                                                        signer,
                                                        catalog_signed,
                                                    } => {
                                                        let tag = if *catalog_signed {
                                                            format!(
                                                                "{} ({})",
                                                                s.insp_sig_verified,
                                                                s.insp_sig_catalog
                                                            )
                                                        } else {
                                                            s.insp_sig_verified.to_string()
                                                        };
                                                        (
                                                            tag,
                                                            pal.success,
                                                            pal.eco_soft,
                                                            signer.clone(),
                                                        )
                                                    }
                                                    SignatureStatus::Unsigned => (
                                                        s.insp_sig_unsigned.to_string(),
                                                        pal.warning,
                                                        pal.warning_soft,
                                                        None,
                                                    ),
                                                    SignatureStatus::Untrusted { reason } => (
                                                        s.insp_sig_untrusted.to_string(),
                                                        pal.danger,
                                                        pal.danger.alpha(0.15),
                                                        Some(reason.clone()),
                                                    ),
                                                    SignatureStatus::Pending => (
                                                        if verifying {
                                                            s.insp_sig_checking.to_string()
                                                        } else {
                                                            s.insp_sig_unverified.to_string()
                                                        },
                                                        pal.text_muted,
                                                        pal.elevated_bg,
                                                        None,
                                                    ),
                                                    SignatureStatus::Error(err) => (
                                                        s.insp_sig_error.to_string(),
                                                        pal.text_muted,
                                                        pal.elevated_bg,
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
                                                format!(
                                                    "0x{:X} · {}",
                                                    m.base_address,
                                                    format_bytes(m.size_bytes)
                                                )
                                            };

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(MODULE_ROW_HEIGHT))
                                                    .pl_3p5()
                                                    .pr(px(20.0))
                                                    .pb_1p5()
                                                    .child(
                                                        v_flex()
                                                            .size_full()
                                                            .min_w_0()
                                                            .justify_between()
                                                            .px_2p5()
                                                            .py_1p5()
                                                            .rounded(pal.radius_control)
                                                            .bg(pal.surface_bg)
                                                            .border_1()
                                                            .border_color(pal.border_subtle)
                                                            .overflow_hidden()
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
                                                                            .font_weight(
                                                                                gpui::FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                pal.text_primary,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                m.name.clone(),
                                                                            )),
                                                                    )
                                                                    .child(badge_pill(
                                                                        sig_label,
                                                                        sig_fg,
                                                                        sig_bg,
                                                                        &pal,
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .font_features(tnum.clone())
                                                                    .text_size(px(10.5))
                                                                    .text_color(pal.text_secondary)
                                                                    .child(ellipsis_text(
                                                                        meta_line,
                                                                    )),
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
                                                                            .font_family(
                                                                                pal.font_mono,
                                                                            )
                                                                            .text_size(px(10.0))
                                                                            .text_color(
                                                                                pal.text_muted,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                path_str,
                                                                            )),
                                                                    )
                                                                    .child(
                                                                        h_flex()
                                                                            .flex_shrink_0()
                                                                            .items_center()
                                                                            .gap(px(2.0))
                                                                            .child(
                                                                                Button::new((
                                                                                    "mod-copy",
                                                                                    idx,
                                                                                ))
                                                                                .ghost()
                                                                                .xsmall()
                                                                                .icon(Icon::new(
                                                                                    IconName::Copy,
                                                                                ))
                                                                                .tooltip(
                                                                                    s.insp_copy_path,
                                                                                )
                                                                                .on_click(
                                                                                    cx.listener(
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
                                                                                    ),
                                                                                ),
                                                                            )
                                                                            .child(
                                                                                Button::new((
                                                                                    "mod-open",
                                                                                    idx,
                                                                                ))
                                                                                .ghost()
                                                                                .xsmall()
                                                                                .icon(Icon::new(
                                                                                    IconName::FolderOpen,
                                                                                ))
                                                                                .tooltip(
                                                                                    s.ctx_open_location,
                                                                                )
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this, _, window, cx| {
                                                                                            this.action_open_location(
                                                                                                Some(path_open.clone()),
                                                                                                mod_name_open.clone(),
                                                                                                window,
                                                                                                cx,
                                                                                            );
                                                                                        },
                                                                                    ),
                                                                                ),
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            )
                                        })
                                        .collect::<Vec<gpui::AnyElement>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(app.inspector_list_scroll_handle.clone()),
                        )
                        .child(Scrollbar::vertical(&app.inspector_list_scroll_handle)),
                )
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
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-network-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(sockets) => {
            if sockets.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_network_empty, p)),
                )
                .into_any_element();
            }

            let total = sockets.len();

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .pl_3p5()
                        .pr(px(20.0))
                        .pt_3()
                        .pb_2()
                        .font_features(tnum.clone())
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(format!("{total} TCP/UDP")),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                            this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
                        }))
                        .child(
                            uniform_list(
                                "insp-network-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let s = tr(this.prefs.language);
                                    let tnum = tabular_font_features();
                                    let LoadState::Loaded(ref list) = this.inspector.sockets else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let sock = list.get(idx)?;
                                            let local = sock.local_endpoint();
                                            let remote = sock.remote_endpoint();
                                            let line = format!("{local}  →  {remote}");
                                            let copy_val = line.clone();
                                            let state_badge = sock.state.map(|st| {
                                                let (fg, bg) = match st {
                                                    TcpState::Listen => (pal.success, pal.eco_soft),
                                                    TcpState::Established => {
                                                        (pal.accent, pal.accent_soft)
                                                    }
                                                    TcpState::TimeWait | TcpState::CloseWait => {
                                                        (pal.warning, pal.warning_soft)
                                                    }
                                                    _ => (pal.text_secondary, pal.elevated_bg),
                                                };
                                                (st.as_str(), fg, bg)
                                            });

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(NETWORK_ROW_HEIGHT))
                                                    .pl_3p5()
                                                    .pr(px(20.0))
                                                    .pb_1p5()
                                                    .child(
                                                        v_flex()
                                                            .size_full()
                                                            .min_w_0()
                                                            .justify_between()
                                                            .px_2p5()
                                                            .py_1p5()
                                                            .rounded(pal.radius_control)
                                                            .bg(pal.surface_bg)
                                                            .border_1()
                                                            .border_color(pal.border_subtle)
                                                            .overflow_hidden()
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
                                                                                sock.protocol
                                                                                    .as_str(),
                                                                                pal.text_primary,
                                                                                pal.elevated_bg,
                                                                                &pal,
                                                                            ))
                                                                            .when_some(
                                                                                state_badge,
                                                                                |el,
                                                                                 (lbl, fg, bg)| {
                                                                                    el.child(
                                                                                        badge_pill(
                                                                                            lbl,
                                                                                            fg,
                                                                                            bg,
                                                                                            &pal,
                                                                                        ),
                                                                                    )
                                                                                },
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        Button::new((
                                                                            "sock-copy",
                                                                            idx,
                                                                        ))
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .icon(Icon::new(
                                                                            IconName::Copy,
                                                                        ))
                                                                        .tooltip(
                                                                            s.insp_copy_endpoint,
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(
                                                                                        copy_val
                                                                                            .clone(),
                                                                                    ),
                                                                                );
                                                                                this.notify_info(
                                                                                    tr(this
                                                                                        .prefs
                                                                                        .language)
                                                                                        .notif_copied_value,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .font_features(tnum.clone())
                                                                    .text_size(px(11.0))
                                                                    .text_color(pal.text_primary)
                                                                    .child(ellipsis_text(line)),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            )
                                        })
                                        .collect::<Vec<gpui::AnyElement>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(app.inspector_list_scroll_handle.clone()),
                        )
                        .child(Scrollbar::vertical(&app.inspector_list_scroll_handle)),
                )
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
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-handles-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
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

    let filtered_indices: Vec<usize> = scan
        .handles
        .iter()
        .enumerate()
        .filter(|(_, h)| matches_handle_filter(h, filter))
        .map(|(i, _)| i)
        .collect();
    let shown_count = filtered_indices.len();

    let header = v_flex()
        .flex_shrink_0()
        .pl_3p5()
        .pr(px(20.0))
        .pt_3()
        .pb_2()
        .gap_2()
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
                            this.reset_scroll_to_top(ScrollTarget::InspectorList);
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
        });

    let body = if shown_count == 0 {
        inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_handles_empty, p)))
            .into_any_element()
    } else {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
            }))
            .child(
                uniform_list(
                    "insp-handles-list",
                    shown_count,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let pal = this.palette.clone();
                        let s = tr(this.prefs.language);
                        let tnum = tabular_font_features();
                        let LoadState::Loaded(ref scan) = this.inspector.handles else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|row_idx| {
                                let &handle_idx = filtered_indices.get(row_idx)?;
                                let h = scan.handles.get(handle_idx)?;
                                let (ty_fg, ty_bg) = match h.object_type.as_str() {
                                    "File" => (pal.accent, pal.accent_soft),
                                    "Key" => (pal.warning, pal.warning_soft),
                                    "Mutant" | "Event" | "Semaphore" | "Section" => {
                                        (pal.eco, pal.eco_soft)
                                    }
                                    _ => (pal.text_secondary, pal.elevated_bg),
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

                                Some(
                                    div()
                                        .w_full()
                                        .h(px(HANDLE_ROW_HEIGHT))
                                        .pl_3p5()
                                        .pr(px(20.0))
                                        .pb_1p5()
                                        .child(
                                            v_flex()
                                                .size_full()
                                                .min_w_0()
                                                .justify_between()
                                                .px_2p5()
                                                .py_1p5()
                                                .rounded(pal.radius_control)
                                                .bg(pal.surface_bg)
                                                .border_1()
                                                .border_color(pal.border_subtle)
                                                .overflow_hidden()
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
                                                                .child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .font_family(pal.font_mono)
                                                                        .font_features(tnum.clone())
                                                                        .text_size(px(11.0))
                                                                        .font_weight(
                                                                            gpui::FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(
                                                                            pal.text_secondary,
                                                                        )
                                                                        .child(format!(
                                                                            "0x{:04X}",
                                                                            h.handle_value
                                                                        )),
                                                                )
                                                                .child(badge_pill_truncating(
                                                                    h.object_type.clone(),
                                                                    ty_fg,
                                                                    ty_bg,
                                                                    &pal,
                                                                )),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .flex_shrink_0()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .font_family(pal.font_mono)
                                                                        .font_features(tnum.clone())
                                                                        .text_size(px(9.5))
                                                                        .text_color(pal.text_muted)
                                                                        .child(format!(
                                                                            "0x{:06X}",
                                                                            h.granted_access
                                                                        )),
                                                                )
                                                                .when_some(name_opt, |el, n| {
                                                                    el.child(
                                                                        Button::new((
                                                                            "hdl-copy",
                                                                            handle_idx,
                                                                        ))
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .icon(Icon::new(
                                                                            IconName::Copy,
                                                                        ))
                                                                        .tooltip(
                                                                            s.insp_copy_handle_name,
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(
                                                                                        n.clone(),
                                                                                    ),
                                                                                );
                                                                                this.notify_info(
                                                                                    tr(this
                                                                                        .prefs
                                                                                        .language)
                                                                                        .notif_copied_value,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .font_family(pal.font_mono)
                                                        .text_size(px(10.5))
                                                        .text_color(if has_real_name {
                                                            pal.text_primary
                                                        } else {
                                                            pal.text_muted
                                                        })
                                                        .child(ellipsis_text(display_name)),
                                                ),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .collect::<Vec<gpui::AnyElement>>()
                    }),
                )
                .size_full()
                .track_scroll(app.inspector_list_scroll_handle.clone()),
            )
            .child(Scrollbar::vertical(&app.inspector_list_scroll_handle))
            .into_any_element()
    };

    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .child(header)
        .child(body)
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

fn render_memory_tab(
    app: &RustMgrApp,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    match &app.inspector.memory_map {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-memory-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(map) => render_memory_loaded(app, map, p, cx).into_any_element(),
    }
}

fn render_memory_loaded(
    app: &RustMgrApp,
    map: &MemoryMapResult,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(app.prefs.language);
    let tnum = tabular_font_features();
    let filter = app.inspector.memory_filter;
    let has_alerts = map.rwx_count > 0 || map.unbacked_exec_count > 0;

    let filters = [
        (MemoryRegionFilter::All, "mf-all", s.insp_mem_filter_all),
        (
            MemoryRegionFilter::Alerts,
            "mf-alerts",
            s.insp_mem_filter_alerts,
        ),
        (
            MemoryRegionFilter::Image,
            "mf-image",
            s.insp_mem_filter_image,
        ),
        (
            MemoryRegionFilter::Private,
            "mf-private",
            s.insp_mem_filter_private,
        ),
        (
            MemoryRegionFilter::Mapped,
            "mf-mapped",
            s.insp_mem_filter_mapped,
        ),
    ];

    let filtered_indices: Vec<usize> = map
        .regions
        .iter()
        .enumerate()
        .filter(|(_, r)| matches_memory_filter(r, filter))
        .map(|(i, _)| i)
        .collect();
    let shown_count = filtered_indices.len();

    let summary_chip = |label: &'static str, value: String, value_color: Hsla| {
        h_flex()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(p.radius_control)
            .bg(p.surface_bg)
            .border_1()
            .border_color(p.border_subtle)
            .overflow_hidden()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(10.0))
                    .text_color(p.text_muted)
                    .child(ellipsis_text(label)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_features(tnum.clone())
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(value_color)
                    .child(value),
            )
    };

    let header = v_flex()
        .flex_shrink_0()
        .pl_3p5()
        .pr(px(20.0))
        .pt_3()
        .pb_2()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .font_features(tnum.clone())
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(ellipsis_text(format!(
                            "{} / {} {}",
                            format_count(shown_count as u64),
                            format_count(map.regions.len() as u64),
                            s.insp_mem_regions_word
                        ))),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .when(map.rwx_count > 0, |el| {
                            el.child(badge_pill(
                                format!("{} {}", s.insp_mem_rwx_badge, map.rwx_count),
                                p.danger,
                                p.danger.alpha(0.16),
                                p,
                            ))
                        })
                        .when(map.unbacked_exec_count > 0, |el| {
                            el.child(badge_pill(
                                format!(
                                    "{} {}",
                                    s.insp_mem_unbacked_badge, map.unbacked_exec_count
                                ),
                                p.warning,
                                p.warning_soft,
                                p,
                            ))
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .grid()
                .grid_cols(2)
                .gap_1p5()
                .child(summary_chip(
                    s.insp_mem_committed,
                    format_bytes(map.total_committed_bytes),
                    p.text_primary,
                ))
                .child(summary_chip(
                    s.insp_mem_private,
                    format_bytes(map.total_private_bytes),
                    p.chart_memory,
                ))
                .child(summary_chip(
                    s.insp_mem_image,
                    format_bytes(map.total_image_bytes),
                    p.accent,
                ))
                .child(summary_chip(
                    s.insp_mem_mapped,
                    format_bytes(map.total_mapped_bytes),
                    p.eco,
                )),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .children(filters.into_iter().map(|(f, id, label)| {
                    let active = f == filter;
                    let alert_tint = f == MemoryRegionFilter::Alerts && has_alerts;
                    let (fg, bg, border) = if active {
                        if alert_tint {
                            (p.danger, p.danger.alpha(0.16), p.danger.alpha(0.45))
                        } else {
                            (p.accent, p.accent_soft, p.accent_border)
                        }
                    } else if alert_tint {
                        (p.warning, p.warning_soft.alpha(0.65), p.warning.alpha(0.3))
                    } else {
                        (p.text_muted, p.surface_bg, p.border_subtle)
                    };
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
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_memory_filter(f, cx);
                        }))
                        .child(
                            div()
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(10.0))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(fg)
                                .child(ellipsis_text(label)),
                        )
                })),
        )
        .when(map.truncated, |el| {
            el.child(muted_notice(
                format!(
                    "{}: {}",
                    s.insp_mem_truncated,
                    format_count(map.regions.len() as u64)
                ),
                p,
            ))
        });

    let body = if shown_count == 0 {
        inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_mem_empty, p)))
            .into_any_element()
    } else {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
            }))
            .child(
                uniform_list(
                    "insp-memory-list",
                    shown_count,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let pal = this.palette.clone();
                        let s = tr(this.prefs.language);
                        let tnum = tabular_font_features();
                        let LoadState::Loaded(ref map) = this.inspector.memory_map else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|row_idx| {
                                let &region_idx = filtered_indices.get(row_idx)?;
                                let r = map.regions.get(region_idx)?;
                                let (type_lbl, type_fg, type_bg) = match r.region_type {
                                    MemoryRegionType::Image => {
                                        (s.insp_mem_image, pal.accent, pal.accent_soft)
                                    }
                                    MemoryRegionType::Private => {
                                        (s.insp_mem_private, pal.chart_memory, pal.elevated_bg)
                                    }
                                    MemoryRegionType::Mapped => {
                                        (s.insp_mem_mapped, pal.eco, pal.eco_soft)
                                    }
                                    MemoryRegionType::Unknown => {
                                        ("—", pal.text_muted, pal.elevated_bg)
                                    }
                                };
                                let (prot_fg, prot_bg) = if r.is_rwx {
                                    (pal.danger, pal.danger.alpha(0.18))
                                } else if r.is_unbacked_exec {
                                    (pal.warning, pal.warning_soft)
                                } else {
                                    (pal.text_secondary, pal.elevated_bg)
                                };
                                let row_border = if r.is_rwx {
                                    pal.danger.alpha(0.45)
                                } else if r.is_unbacked_exec {
                                    pal.warning.alpha(0.42)
                                } else {
                                    pal.border_subtle
                                };
                                let state_tag = match r.state {
                                    MemoryRegionState::Commit => "Commit",
                                    MemoryRegionState::Reserve => "Reserve",
                                    MemoryRegionState::Free => "Free",
                                };
                                let subtitle = r.mapped_file.clone().unwrap_or_else(|| {
                                    format!(
                                        "{state_tag} · alloc 0x{:016X}",
                                        r.allocation_base
                                    )
                                });
                                let has_mapped_file = r.mapped_file.is_some();
                                let copy_payload = match r.mapped_file.as_deref() {
                                    Some(path) => format!(
                                        "0x{:016X} ({}, {}) {}",
                                        r.base_address,
                                        format_bytes(r.size),
                                        r.protect_label,
                                        path
                                    ),
                                    None => format!(
                                        "0x{:016X} ({}, {}, {})",
                                        r.base_address,
                                        format_bytes(r.size),
                                        type_lbl,
                                        r.protect_label
                                    ),
                                };
                                let copy_tip = s.insp_mem_copy_tip;

                                Some(
                                    div()
                                        .w_full()
                                        .h(px(MEMORY_ROW_HEIGHT))
                                        .pl_3p5()
                                        .pr(px(20.0))
                                        .pb_1p5()
                                        .child(
                                            v_flex()
                                                .id(("mem-row", region_idx))
                                                .size_full()
                                                .min_w_0()
                                                .justify_between()
                                                .px_2p5()
                                                .py_1p5()
                                                .rounded(pal.radius_control)
                                                .bg(pal.surface_bg)
                                                .border_1()
                                                .border_color(row_border)
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .hover(|st| st.bg(pal.row_hover_bg))
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(copy_tip).build(window, cx)
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                copy_payload.clone(),
                                                            ),
                                                        );
                                                        this.notify_info(
                                                            tr(this.prefs.language)
                                                                .notif_copied_value,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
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
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .font_family(pal.font_mono)
                                                                        .font_features(tnum.clone())
                                                                        .text_size(px(10.5))
                                                                        .font_weight(
                                                                            gpui::FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(
                                                                            pal.text_primary,
                                                                        )
                                                                        .child(format!(
                                                                            "0x{:016X}",
                                                                            r.base_address
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .overflow_hidden()
                                                                        .font_features(tnum.clone())
                                                                        .text_size(px(10.0))
                                                                        .text_color(pal.text_muted)
                                                                        .child(ellipsis_text(
                                                                            format_bytes(r.size),
                                                                        )),
                                                                ),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .flex_shrink_0()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(badge_pill(
                                                                    type_lbl, type_fg, type_bg,
                                                                    &pal,
                                                                ))
                                                                .child(badge_pill_truncating(
                                                                    r.protect_label.clone(),
                                                                    prot_fg,
                                                                    prot_bg,
                                                                    &pal,
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .min_w_0()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_1p5()
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .font_family(pal.font_mono)
                                                                .text_size(px(10.0))
                                                                .text_color(if has_mapped_file {
                                                                    pal.text_secondary
                                                                } else {
                                                                    pal.text_muted
                                                                })
                                                                .child(ellipsis_text(subtitle)),
                                                        )
                                                        .when(r.is_rwx || r.is_unbacked_exec, |el| {
                                                            el.child(badge_pill(
                                                                if r.is_rwx {
                                                                    s.insp_mem_rwx_badge
                                                                } else {
                                                                    s.insp_mem_unbacked_badge
                                                                },
                                                                if r.is_rwx {
                                                                    pal.danger
                                                                } else {
                                                                    pal.warning
                                                                },
                                                                if r.is_rwx {
                                                                    pal.danger.alpha(0.16)
                                                                } else {
                                                                    pal.warning_soft
                                                                },
                                                                &pal,
                                                            ))
                                                        }),
                                                ),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .collect::<Vec<gpui::AnyElement>>()
                    }),
                )
                .size_full()
                .track_scroll(app.inspector_list_scroll_handle.clone()),
            )
            .child(Scrollbar::vertical(&app.inspector_list_scroll_handle))
            .into_any_element()
    };

    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .child(header)
        .child(body)
}

pub(crate) fn matches_memory_filter(r: &MemoryRegionInfo, filter: MemoryRegionFilter) -> bool {
    match filter {
        MemoryRegionFilter::All => true,
        MemoryRegionFilter::Alerts => r.is_rwx || r.is_unbacked_exec,
        MemoryRegionFilter::Image => r.region_type == MemoryRegionType::Image,
        MemoryRegionFilter::Private => r.region_type == MemoryRegionType::Private,
        MemoryRegionFilter::Mapped => r.region_type == MemoryRegionType::Mapped,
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

    #[test]
    fn memory_region_filter_partitions_types_and_alerts() {
        let mk = |ty: MemoryRegionType, is_rwx: bool, is_unbacked_exec: bool| MemoryRegionInfo {
            base_address: 0x0000_7FF6_0000_0000,
            allocation_base: 0x0000_7FF6_0000_0000,
            size: 4096,
            state: MemoryRegionState::Commit,
            region_type: ty,
            protect: 0x20,
            protect_label: if is_rwx { "RWX" } else { "RX" }.to_string(),
            is_rwx,
            is_unbacked_exec,
            mapped_file: None,
        };

        let img = mk(MemoryRegionType::Image, false, false);
        let priv_rw = mk(MemoryRegionType::Private, false, false);
        let priv_rwx = mk(MemoryRegionType::Private, true, true);
        let mapped_rx = mk(MemoryRegionType::Mapped, false, true);

        assert!(matches_memory_filter(&img, MemoryRegionFilter::All));
        assert!(matches_memory_filter(&img, MemoryRegionFilter::Image));
        assert!(!matches_memory_filter(&img, MemoryRegionFilter::Alerts));
        assert!(!matches_memory_filter(&img, MemoryRegionFilter::Private));

        assert!(matches_memory_filter(&priv_rw, MemoryRegionFilter::Private));
        assert!(!matches_memory_filter(&priv_rw, MemoryRegionFilter::Alerts));

        assert!(matches_memory_filter(&priv_rwx, MemoryRegionFilter::Alerts));
        assert!(matches_memory_filter(
            &priv_rwx,
            MemoryRegionFilter::Private
        ));

        assert!(matches_memory_filter(
            &mapped_rx,
            MemoryRegionFilter::Alerts
        ));
        assert!(matches_memory_filter(
            &mapped_rx,
            MemoryRegionFilter::Mapped
        ));
    }
}
