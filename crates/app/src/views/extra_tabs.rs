//! Additional Task Manager sidebar workspaces:
//! - **App history** (`Журнал приложений`) — session-cumulative CPU time, disk I/O, and peak RAM
//! - **Startup apps** (`Автозагрузка`) — Registry & Startup folder entries with real Enable/Disable
//! - **Users** (`Пользователи`) — active Windows user sessions with expandable per-user processes
//! - **Details** (`Подробности`) — complete flat process list including System/Idle, handles, priority
//! - **Services** (`Службы`) — Win32 Service Control Manager listing with Start / Stop / Restart

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;

use gpui::{Context, Corner, Entity, IntoElement, div, img, prelude::*, px, uniform_list};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Icon, IconName, Side, Sizable as _, h_flex, v_flex};
use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{ProcessInfo, SortDirection, is_windows_explorer};
use sys_core::services::{ServiceInfo, ServiceState};
use sys_core::startup::StartupEntry;

use crate::app::{
    AppHistorySort, DetailsSort, ExportScope, RustMgrApp, ScrollTarget, ServiceFilter,
};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::export::ExportFormat;
use crate::format::{
    format_bytes, format_count, format_cpu_time_ms, format_memory_compact, format_percent,
    format_rate,
};
use crate::i18n::{
    service_start_type_label, service_state_label, startup_source_label, status_label_i18n, tr,
};
use crate::theme::ThemePalette;
use crate::views::processes::populate_process_menu;

const ROW_HEIGHT: f32 = 34.0;
const SCROLLBAR_GUTTER: f32 = 16.0;

// ============================================================================
// 1. App History
// ============================================================================

/// Renders the App History tab (`Журнал приложений`).
pub fn render_app_history_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let q = app.extra_search_query.as_ref().trim().to_ascii_lowercase();
    let (sort_col, sort_dir) = app.app_history_sort;

    let mut entries: Vec<_> = app
        .snapshot
        .app_history
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.display_name.to_ascii_lowercase().contains(&q)
                || e.image_name.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    entries.sort_by(|a, b| {
        let ord = match sort_col {
            AppHistorySort::Name => a
                .display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase()),
            AppHistorySort::CpuTime => a.total_cpu_ms.cmp(&b.total_cpu_ms),
            AppHistorySort::DiskRead => a.total_read_bytes.cmp(&b.total_read_bytes),
            AppHistorySort::DiskWrite => a.total_write_bytes.cmp(&b.total_write_bytes),
            AppHistorySort::PeakMemory => a.peak_memory_bytes.cmp(&b.peak_memory_bytes),
        };
        let directed = match sort_dir {
            SortDirection::Ascending => ord,
            SortDirection::Descending => ord.reverse(),
        };
        directed.then_with(|| b.total_cpu_ms.cmp(&a.total_cpu_ms))
    });

    let total_count = entries.len();
    let sort_hdr = |id: &'static str,
                    label: &'static str,
                    col: AppHistorySort,
                    width: Option<f32>,
                    right: bool| {
        let active = sort_col == col;
        let arrow = if active {
            match sort_dir {
                SortDirection::Ascending => " ▲",
                SortDirection::Descending => " ▼",
            }
        } else {
            ""
        };
        h_flex()
            .id(id)
            .map(|el| match width {
                Some(w) => el.w(px(w)).flex_shrink_0(),
                None => el.flex_1().min_w(px(200.0)),
            })
            .h_full()
            .px_2p5()
            .items_center()
            .map(|el| if right { el.justify_end() } else { el })
            .cursor_pointer()
            .text_size(px(11.5))
            .font_weight(if active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if active { p.accent } else { p.text_muted })
            .hover(|st| st.text_color(p.text_primary))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_app_history_sort(col, cx);
            }))
            .child(format!("{label}{arrow}"))
    };

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_app_history,
            s.hist_subtitle,
            total_count,
            app,
            &p,
            h_flex().into_any_element(),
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
                .child(sort_hdr(
                    "ah-name",
                    s.col_name,
                    AppHistorySort::Name,
                    None,
                    false,
                ))
                .child(
                    div()
                        .w(px(90.0))
                        .flex_shrink_0()
                        .px_2p5()
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_muted)
                        .child(s.col_status),
                )
                .child(sort_hdr(
                    "ah-cpu",
                    s.hist_cpu_time,
                    AppHistorySort::CpuTime,
                    Some(108.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-read",
                    s.hist_disk_read,
                    AppHistorySort::DiskRead,
                    Some(112.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-write",
                    s.hist_disk_write,
                    AppHistorySort::DiskWrite,
                    Some(112.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-ram",
                    s.hist_peak_ram,
                    AppHistorySort::PeakMemory,
                    Some(116.0),
                    true,
                )),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::AppHistory, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "app-history-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let pal = &this.palette;
                            let s = tr(this.prefs.language);
                            let tnum = tabular_font_features();
                            range
                                .map(|idx| {
                                    let entry = &entries[idx];
                                    let active = entry.active_instances > 0;
                                    let path_opt = entry.exe_path.clone();
                                    let name_for_open = entry.display_name.clone();
                                    let row_bg = if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };
                                    h_flex()
                                        .id(("ah-row", idx))
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pr(px(SCROLLBAR_GUTTER))
                                        .items_center()
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(pal.divider.alpha(0.5))
                                        .hover(|st| st.bg(pal.row_hover_bg))
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w(px(200.0))
                                                .px_2p5()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    Icon::new(AppIcon::Clock)
                                                        .xsmall()
                                                        .flex_shrink_0()
                                                        .text_color(if active {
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
                                                        .text_size(px(12.5))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(
                                                            entry.display_name.clone(),
                                                        )),
                                                )
                                                .when(entry.active_instances > 1, |el| {
                                                    el.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1p5()
                                                            .rounded(pal.radius_badge)
                                                            .bg(pal.elevated_bg)
                                                            .font_features(tnum.clone())
                                                            .text_size(px(10.5))
                                                            .text_color(pal.text_muted)
                                                            .child(format!(
                                                                "×{}",
                                                                entry.active_instances
                                                            )),
                                                    )
                                                })
                                                .when_some(path_opt, |el, path| {
                                                    el.child(
                                                        Button::new(("ah-open", idx))
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(Icon::new(IconName::FolderOpen))
                                                            .tooltip(s.ctx_open_location)
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.action_open_location(
                                                                        Some(path.clone()),
                                                                        name_for_open.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                }),
                                        )
                                        .child(div().w(px(90.0)).flex_shrink_0().px_2p5().child(
                                            status_pill(
                                                if active {
                                                    s.hist_state_active
                                                } else {
                                                    s.hist_state_exited
                                                },
                                                active,
                                                pal,
                                            ),
                                        ))
                                        .child(num_cell(
                                            108.0,
                                            format_cpu_time_ms(entry.total_cpu_ms),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            112.0,
                                            format_bytes(entry.total_read_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            112.0,
                                            format_bytes(entry.total_write_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            116.0,
                                            format_bytes(entry.peak_memory_bytes),
                                            pal.text_primary,
                                        ))
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.app_history_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.app_history_scroll_handle)),
        )
}

// ============================================================================
// 2. Startup Apps
// ============================================================================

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
        .gap_1p5()
        .when_some(selected_entry.clone(), |el, sel| {
            let toggle_label = if sel.enabled {
                s.startup_disable
            } else {
                s.startup_enable
            };
            let sel_toggle = sel.clone();
            let sel_open = sel.clone();
            el.child(
                Button::new("startup-toggle-btn")
                    .small()
                    .map(|b| {
                        if sel.enabled {
                            b.warning()
                        } else {
                            b.primary()
                        }
                    })
                    .label(toggle_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.action_toggle_startup(sel_toggle.clone(), window, cx);
                    })),
            )
            .when_some(sel_open.exe_path.clone(), |el2, path| {
                let nm = sel_open.name.clone();
                el2.child(
                    Button::new("startup-open-loc")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::FolderOpen))
                        .tooltip(s.ctx_open_location)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_open_location(Some(path.clone()), nm.clone(), window, cx);
                        })),
                )
            })
        })
        .child(
            Button::new("startup-refresh-btn")
                .ghost()
                .small()
                .icon(Icon::new(AppIcon::RefreshCw))
                .label(s.refresh)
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
                                                .px_2p5()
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
                                                        .text_size(px(12.5))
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
                                        .child(div().w(px(104.0)).flex_shrink_0().px_2p5().child(
                                            status_pill(
                                                if entry.enabled {
                                                    s.startup_enabled
                                                } else {
                                                    s.startup_disabled
                                                },
                                                entry.enabled,
                                                pal,
                                            ),
                                        ))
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
                                                    Button::new(("st-toggle", idx))
                                                        .ghost()
                                                        .xsmall()
                                                        .label(if entry.enabled {
                                                            s.startup_disable
                                                        } else {
                                                            s.startup_enable
                                                        })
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

pub(crate) enum UserDisplayRow {
    UserHeader {
        key: String,
        label: String,
        session_id: u32,
        process_count: usize,
        expanded: bool,
        total_cpu: f32,
        total_mem: u64,
        total_disk: u64,
        total_gpu: f32,
    },
    Process(usize),
}

/// Builds the visible flat row projection for the `Users` tab (used by rendering & keyboard nav).
#[must_use]
pub(crate) fn visible_user_rows(
    processes: &[ProcessInfo],
    per_gpu: &FxHashMap<u32, f32>,
    query: &str,
    expanded_users: &FxHashSet<String>,
    unknown_user: &str,
) -> (usize, Vec<UserDisplayRow>) {
    let q = query.trim().to_ascii_lowercase();
    let mut groups: BTreeMap<(u32, String), Vec<usize>> = BTreeMap::new();
    for (idx, proc) in processes.iter().enumerate() {
        if proc.pid == 0 {
            continue;
        }
        let user_lbl = proc
            .username
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| unknown_user.to_string());
        if !q.is_empty()
            && !user_lbl.to_ascii_lowercase().contains(&q)
            && !proc.display_name().to_ascii_lowercase().contains(&q)
            && !proc.name.to_ascii_lowercase().contains(&q)
        {
            continue;
        }
        groups
            .entry((proc.session_id, user_lbl))
            .or_default()
            .push(idx);
    }

    let user_count = groups.len();
    let mut rows: Vec<UserDisplayRow> = Vec::new();
    for ((session_id, label), mut indices) in groups {
        let key = format!("{session_id}:{label}");
        let expanded = expanded_users.contains(&key) || !q.is_empty();
        let mut total_cpu = 0.0_f32;
        let mut total_mem = 0_u64;
        let mut total_disk = 0_u64;
        let mut total_gpu = 0.0_f32;
        for &i in &indices {
            let pr = &processes[i];
            total_cpu += pr.cpu_percent;
            total_mem = total_mem.saturating_add(pr.memory_private_bytes);
            total_disk = total_disk.saturating_add(
                pr.disk_read_bytes_per_sec
                    .saturating_add(pr.disk_write_bytes_per_sec),
            );
            total_gpu += per_gpu.get(&pr.pid).copied().unwrap_or(0.0);
        }
        rows.push(UserDisplayRow::UserHeader {
            key,
            label,
            session_id,
            process_count: indices.len(),
            expanded,
            total_cpu: total_cpu.min(100.0),
            total_mem,
            total_disk,
            total_gpu: total_gpu.min(100.0),
        });
        if expanded {
            indices.sort_by(|&a, &b| {
                processes[b]
                    .cpu_percent
                    .total_cmp(&processes[a].cpu_percent)
                    .then_with(|| {
                        processes[b]
                            .memory_private_bytes
                            .cmp(&processes[a].memory_private_bytes)
                    })
            });
            for i in indices {
                rows.push(UserDisplayRow::Process(i));
            }
        }
    }
    (user_count, rows)
}

/// Renders the Users tab (`Пользователи`) with expandable per-user process breakdowns.
pub fn render_users_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let per_gpu = &app.snapshot.gpu.per_process_gpu_percent;
    let (user_count, rows) = visible_user_rows(
        &app.snapshot.processes,
        per_gpu,
        app.extra_search_query.as_ref(),
        &app.expanded_users,
        s.users_unknown,
    );

    let row_count = rows.len();
    let selected = app.selected_process_info().cloned();
    let actions = h_flex()
        .items_center()
        .gap_1p5()
        .when_some(selected, |el, sel| {
            let pid = sel.pid;
            let nm = sel.name.clone();
            if is_windows_explorer(&nm) {
                el.child(
                    Button::new("users-restart-explorer")
                        .warning()
                        .small()
                        .icon(Icon::new(AppIcon::RefreshCw))
                        .label(s.restart_explorer)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_restart_explorer(pid, window, cx);
                        })),
                )
            } else {
                el.child(
                    Button::new("users-end-task")
                        .danger()
                        .small()
                        .icon(Icon::new(AppIcon::Power))
                        .label(s.end_task)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_kill(pid, nm.clone(), window, cx);
                        })),
                )
            }
        })
        .into_any_element();

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_users,
            s.users_subtitle,
            user_count,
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
                .child(plain_hdr(s.col_user, None, false, &p))
                .child(plain_hdr(s.col_pid, Some(78.0), true, &p))
                .child(plain_hdr(s.col_cpu, Some(82.0), true, &p))
                .child(plain_hdr(s.col_memory, Some(106.0), true, &p))
                .child(plain_hdr(s.col_disk, Some(104.0), true, &p))
                .child(plain_hdr(s.col_gpu, Some(78.0), true, &p)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Users, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "users-list",
                        row_count,
                        cx.processor(move |this, range: Range<usize>, window, cx| {
                            let pal = this.palette.clone();
                            let lang = this.prefs.language;
                            let s = tr(lang);
                            let tnum = tabular_font_features();
                            let entity = cx.entity();
                            range
                                .map(|idx| match &rows[idx] {
                                    UserDisplayRow::UserHeader {
                                        key,
                                        label,
                                        session_id,
                                        process_count,
                                        expanded,
                                        total_cpu,
                                        total_mem,
                                        total_disk,
                                        total_gpu,
                                    } => {
                                        let toggle_key = key.clone();
                                        let chev = if *expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        };
                                        h_flex()
                                            .id(("usr-hdr", idx))
                                            .w_full()
                                            .h(px(ROW_HEIGHT))
                                            .pr(px(SCROLLBAR_GUTTER))
                                            .items_center()
                                            .bg(pal.surface_bg)
                                            .border_b_1()
                                            .border_color(pal.border_subtle)
                                            .cursor_pointer()
                                            .hover(|st| st.bg(pal.row_hover_bg))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this.expanded_users.remove(&toggle_key) {
                                                    this.expanded_users.insert(toggle_key.clone());
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w(px(200.0))
                                                    .px_2p5()
                                                    .gap_2()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        Icon::new(chev)
                                                            .xsmall()
                                                            .flex_shrink_0()
                                                            .text_color(pal.text_muted),
                                                    )
                                                    .child(
                                                        Icon::new(AppIcon::Users)
                                                            .xsmall()
                                                            .flex_shrink_0()
                                                            .text_color(pal.accent),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .text_size(px(12.5))
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(pal.text_primary)
                                                            .child(ellipsis_text(label.clone())),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1p5()
                                                            .rounded(pal.radius_badge)
                                                            .bg(pal.elevated_bg)
                                                            .font_features(tnum.clone())
                                                            .text_size(px(10.5))
                                                            .text_color(pal.text_muted)
                                                            .child(format!(
                                                                "{} {} · {process_count}",
                                                                s.users_session, session_id
                                                            )),
                                                    ),
                                            )
                                            .child(num_cell(78.0, "—".to_string(), pal.text_muted))
                                            .child(num_cell(
                                                82.0,
                                                format_percent(*total_cpu),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                106.0,
                                                format_memory_compact(*total_mem),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                104.0,
                                                format_rate(*total_disk),
                                                pal.text_secondary,
                                            ))
                                            .child(num_cell(
                                                78.0,
                                                format_percent(*total_gpu),
                                                pal.text_secondary,
                                            ))
                                            .into_any_element()
                                    }
                                    UserDisplayRow::Process(proc_idx) => {
                                        let Some(proc) =
                                            this.snapshot.processes.get(*proc_idx).cloned()
                                        else {
                                            return div().h(px(ROW_HEIGHT)).into_any_element();
                                        };
                                        let pkey = proc.key();
                                        let pid = proc.pid;
                                        let is_sel = this.selected_process == Some(pkey);
                                        let gpu_val = this
                                            .snapshot
                                            .gpu
                                            .per_process_gpu_percent
                                            .get(&pid)
                                            .copied()
                                            .unwrap_or(0.0);
                                        let icon_img = this.resolve_process_icon(&proc, window);
                                        let cur_prio = this
                                            .selected_priority
                                            .filter(|(p, _)| *p == pid)
                                            .map(|(_, pr)| pr);
                                        let proc_for_menu = proc.clone();
                                        let ent_menu = entity.clone();

                                        h_flex()
                                            .id(("usr-proc", idx))
                                            .w_full()
                                            .h(px(ROW_HEIGHT))
                                            .pr(px(SCROLLBAR_GUTTER))
                                            .items_center()
                                            .bg(if is_sel {
                                                pal.row_selected_bg
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .border_b_1()
                                            .border_color(pal.divider.alpha(0.4))
                                            .cursor_pointer()
                                            .hover(|st| {
                                                if is_sel { st } else { st.bg(pal.row_hover_bg) }
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_process_row(
                                                    Some(pkey),
                                                    Some(pid),
                                                    None,
                                                    None,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w(px(200.0))
                                                    .pl(px(34.0))
                                                    .pr_2p5()
                                                    .gap_2()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(small_icon_slot(icon_img, &pal))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .text_size(px(12.5))
                                                            .text_color(pal.text_primary)
                                                            .child(ellipsis_text(
                                                                proc.display_name().to_string(),
                                                            )),
                                                    ),
                                            )
                                            .child(num_cell(78.0, pid.to_string(), pal.text_muted))
                                            .child(num_cell(
                                                82.0,
                                                format_percent(proc.cpu_percent),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                106.0,
                                                format_memory_compact(proc.memory_private_bytes),
                                                pal.text_primary,
                                            ))
                                            .child(num_cell(
                                                104.0,
                                                format_rate(
                                                    proc.disk_read_bytes_per_sec.saturating_add(
                                                        proc.disk_write_bytes_per_sec,
                                                    ),
                                                ),
                                                pal.text_secondary,
                                            ))
                                            .child(num_cell(
                                                78.0,
                                                format_percent(gpu_val),
                                                pal.text_secondary,
                                            ))
                                            .context_menu(move |menu, window, cx| {
                                                populate_process_menu(
                                                    menu,
                                                    &proc_for_menu,
                                                    cur_prio,
                                                    lang,
                                                    ent_menu.clone(),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .into_any_element()
                                    }
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.users_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.users_scroll_handle)),
        )
}

// ============================================================================
// 4. Details (Complete flat table including System Idle Process & System)
// ============================================================================

/// Returns sorted, search-filtered process indices matching the `Details` table order.
#[must_use]
pub(crate) fn sorted_filtered_details_indices(
    processes: &[ProcessInfo],
    query: &str,
    sort: (DetailsSort, SortDirection),
) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    let (sort_col, sort_dir) = sort;
    let mut indices: Vec<usize> = processes
        .iter()
        .enumerate()
        .filter(|(_, pr)| {
            if q.is_empty() {
                return true;
            }
            pr.name.to_ascii_lowercase().contains(&q)
                || pr.pid.to_string().contains(&q)
                || pr
                    .username
                    .as_deref()
                    .is_some_and(|u| u.to_ascii_lowercase().contains(&q))
                || pr
                    .metadata
                    .as_deref()
                    .and_then(|m| m.file_description.as_deref())
                    .is_some_and(|d| d.to_ascii_lowercase().contains(&q))
        })
        .map(|(i, _)| i)
        .collect();

    indices.sort_by(|&ai, &bi| {
        let a = &processes[ai];
        let b = &processes[bi];
        let ord = match sort_col {
            DetailsSort::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            DetailsSort::Pid => a.pid.cmp(&b.pid),
            DetailsSort::Status => (a.status as u8).cmp(&(b.status as u8)),
            DetailsSort::User => a
                .username
                .as_deref()
                .unwrap_or("")
                .cmp(b.username.as_deref().unwrap_or("")),
            DetailsSort::Cpu => a.cpu_percent.total_cmp(&b.cpu_percent),
            DetailsSort::PrivateMem => a.memory_private_bytes.cmp(&b.memory_private_bytes),
            DetailsSort::WorkingSet => a.memory_working_set_bytes.cmp(&b.memory_working_set_bytes),
            DetailsSort::Threads => a.thread_count.cmp(&b.thread_count),
            DetailsSort::Handles => a.handle_count.cmp(&b.handle_count),
            DetailsSort::Priority => a.base_priority.cmp(&b.base_priority),
        };
        let directed = match sort_dir {
            SortDirection::Ascending => ord,
            SortDirection::Descending => ord.reverse(),
        };
        directed.then_with(|| a.pid.cmp(&b.pid))
    });
    indices
}

/// Renders the Details tab (`Подробности`) with full flat process listing including PID 0 & PID 4.
pub fn render_details_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let (sort_col, sort_dir) = app.details_sort;
    let indices = sorted_filtered_details_indices(
        &app.snapshot.processes,
        app.extra_search_query.as_ref(),
        app.details_sort,
    );

    let total_count = indices.len();
    let selected = app.selected_process_info().cloned();
    let actions = h_flex()
        .items_center()
        .gap_1p5()
        .child(export_table_button(
            "details-export-btn",
            ExportScope::Details,
            app.prefs.language,
            cx.entity(),
        ))
        .child(
            Button::new("details-run-task")
                .ghost()
                .small()
                .icon(Icon::new(AppIcon::Terminal))
                .label(s.run_new_task)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_run_task_dialog(window, cx);
                })),
        )
        .when_some(selected, |el, sel| {
            let pid = sel.pid;
            let nm = sel.name.clone();
            if is_windows_explorer(&nm) {
                el.child(
                    Button::new("details-restart-explorer")
                        .warning()
                        .small()
                        .icon(Icon::new(AppIcon::RefreshCw))
                        .label(s.restart_explorer)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_restart_explorer(pid, window, cx);
                        })),
                )
            } else {
                el.child(
                    Button::new("details-end-task")
                        .danger()
                        .small()
                        .icon(Icon::new(AppIcon::Power))
                        .label(s.end_task)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_kill(pid, nm.clone(), window, cx);
                        })),
                )
            }
        })
        .into_any_element();

    let sort_hdr = |id: &'static str,
                    label: &'static str,
                    col: DetailsSort,
                    width: Option<f32>,
                    right: bool| {
        let active = sort_col == col;
        let arrow = if active {
            match sort_dir {
                SortDirection::Ascending => " ▲",
                SortDirection::Descending => " ▼",
            }
        } else {
            ""
        };
        h_flex()
            .id(id)
            .map(|el| match width {
                Some(w) => el.w(px(w)).flex_shrink_0(),
                None => el.flex_1().min_w(px(90.0)),
            })
            .h_full()
            .px_2()
            .items_center()
            .overflow_hidden()
            .map(|el| if right { el.justify_end() } else { el })
            .cursor_pointer()
            .text_size(px(11.5))
            .font_weight(if active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if active { p.accent } else { p.text_muted })
            .hover(|st| st.text_color(p.text_primary))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_details_sort(col, cx);
            }))
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .child(ellipsis_text(format!("{label}{arrow}"))),
            )
    };

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_details,
            s.details_subtitle,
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
                .child(sort_hdr(
                    "det-name",
                    s.col_name,
                    DetailsSort::Name,
                    Some(164.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-pid",
                    s.col_pid,
                    DetailsSort::Pid,
                    Some(60.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-status",
                    s.col_status,
                    DetailsSort::Status,
                    Some(90.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-user",
                    s.col_user,
                    DetailsSort::User,
                    Some(106.0),
                    false,
                ))
                .child(sort_hdr(
                    "det-cpu",
                    s.col_cpu,
                    DetailsSort::Cpu,
                    Some(62.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-mem",
                    s.col_memory,
                    DetailsSort::PrivateMem,
                    Some(82.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-ws",
                    s.col_working_set,
                    DetailsSort::WorkingSet,
                    Some(106.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-thr",
                    s.col_threads,
                    DetailsSort::Threads,
                    Some(68.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-hdl",
                    s.col_handles,
                    DetailsSort::Handles,
                    Some(98.0),
                    true,
                ))
                .child(sort_hdr(
                    "det-prio",
                    s.col_priority,
                    DetailsSort::Priority,
                    Some(82.0),
                    true,
                ))
                .child(plain_hdr(s.col_description, None, false, &p)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::Details, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "details-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, window, cx| {
                            let pal = this.palette.clone();
                            let lang = this.prefs.language;
                            let entity = cx.entity();
                            range
                                .map(|idx| {
                                    let Some(proc): Option<ProcessInfo> =
                                        this.snapshot.processes.get(indices[idx]).cloned()
                                    else {
                                        return div().h(px(ROW_HEIGHT)).into_any_element();
                                    };
                                    let pkey = proc.key();
                                    let pid = proc.pid;
                                    let is_sel = this.selected_process == Some(pkey);
                                    let icon_img = this.resolve_process_icon(&proc, window);
                                    let desc = proc
                                        .metadata
                                        .as_deref()
                                        .and_then(|m| m.file_description.as_deref())
                                        .unwrap_or("")
                                        .to_string();
                                    let user = proc.username.as_deref().unwrap_or("—").to_string();
                                    let cur_prio = this
                                        .selected_priority
                                        .filter(|(p, _)| *p == pid)
                                        .map(|(_, pr)| pr);
                                    let proc_for_menu = proc.clone();
                                    let ent_menu = entity.clone();
                                    let row_bg = if is_sel {
                                        pal.row_selected_bg
                                    } else if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };

                                    h_flex()
                                        .id(("det-row", idx))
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
                                            this.select_process_row(
                                                Some(pkey),
                                                Some(pid),
                                                None,
                                                None,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            h_flex()
                                                .w(px(164.0))
                                                .flex_shrink_0()
                                                .px_2()
                                                .gap_1p5()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(small_icon_slot(icon_img, &pal))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(px(12.0))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(proc.name.clone())),
                                                ),
                                        )
                                        .child(num_cell(60.0, pid.to_string(), pal.text_muted))
                                        .child(text_cell(
                                            90.0,
                                            status_label_i18n(proc.status, lang).to_string(),
                                            pal.text_secondary,
                                        ))
                                        .child(text_cell(106.0, user, pal.text_secondary))
                                        .child(num_cell(
                                            62.0,
                                            format_percent(proc.cpu_percent),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            82.0,
                                            format_memory_compact(proc.memory_private_bytes),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            106.0,
                                            format_memory_compact(proc.memory_working_set_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            68.0,
                                            format_count(u64::from(proc.thread_count)),
                                            pal.text_muted,
                                        ))
                                        .child(num_cell(
                                            98.0,
                                            format_count(u64::from(proc.handle_count)),
                                            pal.text_muted,
                                        ))
                                        .child(num_cell(
                                            82.0,
                                            proc.base_priority.to_string(),
                                            pal.text_muted,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(80.0))
                                                .px_2()
                                                .overflow_hidden()
                                                .text_size(px(11.5))
                                                .text_color(pal.text_muted)
                                                .child(ellipsis_text(desc)),
                                        )
                                        .context_menu(move |menu, window, cx| {
                                            populate_process_menu(
                                                menu,
                                                &proc_for_menu,
                                                cur_prio,
                                                lang,
                                                ent_menu.clone(),
                                                window,
                                                cx,
                                            )
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.details_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.details_scroll_handle)),
        )
}

// ============================================================================
// 5. Services
// ============================================================================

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
        .gap_1p5()
        .child(
            TabBar::new("services-filter-tabs")
                .segmented()
                .small()
                .selected_index(filter_idx)
                .child(Tab::new().label(s.services_filter_all))
                .child(Tab::new().label(s.services_filter_running))
                .child(Tab::new().label(s.services_filter_stopped))
                .on_click(move |&idx, _, cx| {
                    let next = match idx {
                        1 => ServiceFilter::Running,
                        2 => ServiceFilter::Stopped,
                        _ => ServiceFilter::All,
                    };
                    ent_filter.update(cx, |this, cx| {
                        this.services_filter = next;
                        cx.notify();
                    });
                }),
        )
        .when_some(selected_svc, |el, sv| {
            let name_start = sv.name.clone();
            let name_stop = sv.name.clone();
            let name_restart = sv.name.clone();
            let is_running = sv.state == ServiceState::Running;
            let pid_opt = sv.pid;
            el.when(!is_running, |el2| {
                el2.child(
                    Button::new("svc-start")
                        .primary()
                        .small()
                        .icon(Icon::new(AppIcon::Play))
                        .label(s.services_start)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_start_service(name_start.clone(), window, cx);
                        })),
                )
            })
            .when(is_running, |el2| {
                el2.child(
                    Button::new("svc-stop")
                        .danger()
                        .small()
                        .icon(Icon::new(AppIcon::Pause))
                        .label(s.services_stop)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_stop_service(name_stop.clone(), window, cx);
                        })),
                )
                .child(
                    Button::new("svc-restart")
                        .ghost()
                        .small()
                        .icon(Icon::new(AppIcon::RefreshCw))
                        .label(s.services_restart)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.action_restart_service(name_restart.clone(), window, cx);
                        })),
                )
            })
            .when_some(pid_opt, |el2, pid| {
                el2.child(
                    Button::new("svc-go-details")
                        .ghost()
                        .small()
                        .label(s.services_go_details)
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
            cx.entity(),
        ))
        .child(
            Button::new("services-refresh-btn")
                .ghost()
                .small()
                .icon(Icon::new(AppIcon::RefreshCw))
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
                .child(plain_hdr(s.services_start_type, Some(102.0), false, &p)),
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
                                                .px_2p5()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .size(px(6.5))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(if is_running {
                                                            pal.success
                                                        } else {
                                                            pal.text_muted.alpha(0.55)
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(px(12.5))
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
                                                .px_2p5()
                                                .overflow_hidden()
                                                .text_size(px(12.0))
                                                .text_color(pal.text_secondary)
                                                .child(ellipsis_text(sv.display_name.clone())),
                                        )
                                        .child(div().w(px(112.0)).flex_shrink_0().px_2p5().child(
                                            status_pill(
                                                service_state_label(sv.state, lang),
                                                is_running,
                                                pal,
                                            ),
                                        ))
                                        .child(text_cell(
                                            102.0,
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

fn export_table_button(
    id: &'static str,
    scope: ExportScope,
    lang: crate::i18n::Language,
    entity: Entity<RustMgrApp>,
) -> impl IntoElement {
    let s = tr(lang);
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(AppIcon::Download))
        .label(s.export_label)
        .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
            let e_csv = entity.clone();
            let e_json = entity.clone();
            menu.check_side(Side::Right)
                .item(
                    PopupMenuItem::new(s.export_csv).on_click(move |_, window, cx| {
                        e_csv.update(cx, |this, cx| {
                            this.action_export_table(scope, ExportFormat::Csv, window, cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(s.export_json).on_click(move |_, window, cx| {
                        e_json.update(cx, |this, cx| {
                            this.action_export_table(scope, ExportFormat::Json, window, cx);
                        });
                    }),
                )
        })
}

fn render_tab_header(
    title: &'static str,
    subtitle: &'static str,
    count: usize,
    app: &RustMgrApp,
    p: &ThemePalette,
    actions: gpui::AnyElement,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2p5()
        .gap_2()
        .bg(p.surface_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x_3()
                .gap_y_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(180.0))
                        .gap(px(1.0))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.0))
                                        .rounded(p.radius_badge)
                                        .bg(p.elevated_bg)
                                        .font_features(tabular_font_features())
                                        .text_size(px(11.0))
                                        .text_color(p.text_muted)
                                        .child(count.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(11.5))
                                .text_color(p.text_muted)
                                .child(ellipsis_text(subtitle)),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .max_w_full()
                        .child(
                            div().w(px(196.0)).child(
                                Input::new(&app.extra_search_input)
                                    .small()
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(IconName::Search)
                                            .xsmall()
                                            .text_color(p.text_muted),
                                    ),
                            ),
                        )
                        .child(actions),
                ),
        )
}

fn plain_hdr(
    label: &'static str,
    width: Option<f32>,
    right: bool,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .map(|el| match width {
            Some(w) => el.w(px(w)).flex_shrink_0(),
            None => el.flex_1().min_w(px(80.0)),
        })
        .h_full()
        .px_2p5()
        .items_center()
        .overflow_hidden()
        .map(|el| if right { el.justify_end() } else { el })
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p.text_muted)
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .child(ellipsis_text(label)),
        )
}

fn num_cell(width: f32, text: String, color: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2()
        .items_center()
        .justify_end()
        .overflow_hidden()
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .font_features(tabular_font_features())
                .text_size(px(12.0))
                .text_color(color)
                .child(ellipsis_text(text)),
        )
}

fn text_cell(width: f32, text: String, color: gpui::Hsla) -> impl IntoElement {
    h_flex()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2p5()
        .items_center()
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(12.0))
                .text_color(color)
                .child(ellipsis_text(text)),
        )
}

fn status_pill(label: &'static str, positive: bool, p: &ThemePalette) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .whitespace_nowrap()
        .bg(if positive {
            p.success.alpha(0.14)
        } else {
            p.elevated_bg
        })
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(if positive { p.success } else { p.text_muted })
        .child(label)
}

fn small_icon_slot(
    icon: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .size(px(16.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(match icon {
            Some(ri) => img(ri).size(px(15.0)).into_any_element(),
            None => Icon::new(AppIcon::Cpu)
                .xsmall()
                .text_color(p.text_muted)
                .into_any_element(),
        })
}
