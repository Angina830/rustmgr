use gpui::{ClipboardItem, Context, Hsla, IntoElement, div, prelude::*};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::divider::Divider;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::inspector::DumpKind;
use sys_core::process::{ProcessInfo, ProcessStatus, is_windows_explorer};

use crate::app::{RustMgrApp, can_dump_process};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ButtonTone, ICON_BTN_COMPACT, action_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{
    format_bytes, format_count, format_memory_compact, format_percent, format_rate,
};
use crate::i18n::tr;
use crate::theme::{ThemePalette, TypeScale};

use super::common::*;
use super::peb_token::{render_peb_card, render_token_card};

pub(super) fn render_overview_tab(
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
            .px_2()
            .py_2()
            .gap_1()
            .min_w_0()
            .rounded(p.radius_control)
            .bg(p.surface_bg)
            .border_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .text_size(TypeScale::caption())
                    .text_color(p.text_muted)
                    .child(label),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_features(tnum.clone())
                    .text_size(TypeScale::title())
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
                .gap_1()
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            action_btn(
                                "insp-primary-kill-or-restart",
                                if is_exp {
                                    ButtonTone::Primary
                                } else {
                                    ButtonTone::Danger
                                },
                                Some(Icon::new(if is_exp {
                                    AppIcon::RefreshCw
                                } else {
                                    AppIcon::Power
                                })),
                                Some(if is_exp {
                                    s.restart_explorer
                                } else {
                                    s.end_task
                                }),
                                false,
                                ICON_BTN_COMPACT,
                                None,
                                p,
                            )
                            .flex_1()
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if is_exp {
                                        this.action_restart_explorer(pid, window, cx);
                                    } else {
                                        this.action_kill(
                                            pid,
                                            name_for_kill.to_string(),
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            )),
                        )
                        .when(!is_exp, |el| {
                            el.child(
                                action_btn(
                                    "insp-kill-tree",
                                    ButtonTone::Outline,
                                    Some(Icon::new(AppIcon::ListTree).text_color(p.danger)),
                                    Some(s.insp_end_tree),
                                    false,
                                    ICON_BTN_COMPACT,
                                    Some(s.insp_end_tree_tip),
                                    p,
                                )
                                .flex_1()
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.action_kill_tree(
                                            pid,
                                            name_for_tree.to_string(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                )
                .child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap_1()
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
                                        name_for_susp.to_string(),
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
                                        name_for_eco.to_string(),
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
                                        name_for_aff.to_string(),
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
                                        name_for_loc.to_string(),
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
                                        name_for_mini.to_string(),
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
                                        name_for_full.to_string(),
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
                .child(Divider::horizontal().my_2().color(p.divider))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(TypeScale::body_sm())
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
                        .text_size(TypeScale::body_sm())
                        .text_color(p.text_secondary)
                        .child(exe_str),
                ),
        )
}
