use gpui::{ClipboardItem, Context, ScrollStrategy, SharedString, Window};
use gpui_component::WindowExt as _;

use crate::export::ExportFormat;
use crate::format::format_bytes;
use crate::i18n::{status_label_i18n, tr};
use crate::process_model::{ProcessDisplayRow, ProcessViewMode};
use crate::theme::ThemeStyle;
use crate::views;

use super::*;

/// Returns whether holding `Ctrl` should temporarily freeze process table updates.
#[must_use]
pub(crate) fn should_ctrl_freeze(
    modifiers_ctrl: bool,
    modifiers_alt: bool,
    window_active: bool,
    text_input_focused: bool,
    dialog_open: bool,
    tab: ActiveTab,
) -> bool {
    modifiers_ctrl
        && !modifiers_alt
        && window_active
        && !text_input_focused
        && !dialog_open
        && matches!(
            tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        )
}

/// Steps from `current` by `delta` rows, skipping non-selectable items (e.g. Category headers).
/// Uses `isize::MIN` for `Home` and `isize::MAX` for `End`.
#[must_use]
pub(crate) fn step_selectable_index(
    total: usize,
    current: Option<usize>,
    delta: isize,
    is_selectable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    if delta == isize::MIN {
        return (0..total).find(|&i| is_selectable(i));
    }
    if delta == isize::MAX {
        return (0..total).rev().find(|&i| is_selectable(i));
    }
    let Some(cur) = current.filter(|&i| i < total) else {
        return if delta >= 0 {
            (0..total).find(|&i| is_selectable(i))
        } else {
            (0..total).rev().find(|&i| is_selectable(i))
        };
    };
    if delta == 0 {
        return if is_selectable(cur) {
            Some(cur)
        } else {
            (cur..total)
                .find(|&i| is_selectable(i))
                .or_else(|| (0..cur).rev().find(|&i| is_selectable(i)))
        };
    }

    let target = if delta > 0 {
        cur.saturating_add(delta as usize).min(total - 1)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    };
    if delta > 0 {
        (target..total)
            .find(|&i| is_selectable(i))
            .or_else(|| (cur + 1..=target).rev().find(|&i| is_selectable(i)))
            .or(Some(cur))
    } else {
        (0..=target)
            .rev()
            .find(|&i| is_selectable(i))
            .or_else(|| (target..cur).find(|&i| is_selectable(i)))
            .or(Some(cur))
    }
}

impl RustMgrApp {
    pub(super) fn on_focus_search(
        &mut self,
        _: &FocusSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if self.active_tab == ActiveTab::Processes {
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else if matches!(
            self.active_tab,
            ActiveTab::AppHistory
                | ActiveTab::Startup
                | ActiveTab::Users
                | ActiveTab::Details
                | ActiveTab::Services
        ) {
            self.extra_search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.active_tab = ActiveTab::Processes;
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn on_dismiss_or_clear(
        &mut self,
        _: &DismissOrClear,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            if let Some(st) = self.active_file_lock_state.take() {
                st.update(cx, |state, _| {
                    state.closed = true;
                });
            }
            window.close_dialog(cx);
            return;
        }
        if !self.search_query.is_empty() {
            self.search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search_query = SharedString::default();
            self.port_search_cache = None;
            self.projected_dirty = true;
            cx.notify();
            return;
        }
        if !self.extra_search_query.is_empty() {
            self.extra_search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.extra_search_query = SharedString::default();
            cx.notify();
            return;
        }
        window.focus(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn refresh_current_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poller.refresh_now();
        if self.active_tab == ActiveTab::Startup {
            self.refresh_startup_entries(cx);
        } else if self.active_tab == ActiveTab::Services {
            self.refresh_services_list(cx);
        } else if self.active_tab == ActiveTab::Settings {
            self.refresh_system_integration_status(cx);
        } else if self.active_tab == ActiveTab::Processes
            && self.prefs.show_process_inspector
            && self.selected_process.is_some()
        {
            self.refresh_active_inspector_tab(cx);
        }
        self.notify_info(tr(self.prefs.language).notif_refreshed, window, cx);
    }

    pub(super) fn on_refresh_now(
        &mut self,
        _: &RefreshNow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_current_view(window, cx);
    }

    pub(super) fn on_toggle_pause(
        &mut self,
        _: &TogglePause,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_pause(cx);
    }

    pub(super) fn on_kill_selected(
        &mut self,
        _: &KillSelectedProcess,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.active_tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        ) || window.has_active_dialog(cx)
            || window.has_focused_input(cx)
        {
            return;
        }
        if let Some(proc) = self.selected_process_info().cloned() {
            self.action_kill(proc.pid, proc.name.to_string(), window, cx);
        }
    }

    pub(super) fn on_tab_processes(
        &mut self,
        _: &TabProcesses,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Processes, cx);
    }

    pub(super) fn on_tab_performance(
        &mut self,
        _: &TabPerformance,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Performance, cx);
    }

    pub(super) fn on_tab_app_history(
        &mut self,
        _: &TabAppHistory,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::AppHistory, cx);
    }

    pub(super) fn on_tab_startup(
        &mut self,
        _: &TabStartup,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Startup, cx);
    }

    pub(super) fn on_tab_users(&mut self, _: &TabUsers, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Users, cx);
    }

    pub(super) fn on_tab_details(
        &mut self,
        _: &TabDetails,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Details, cx);
    }

    pub(super) fn on_tab_services(
        &mut self,
        _: &TabServices,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Services, cx);
    }

    pub(super) fn on_tab_settings(
        &mut self,
        _: &TabSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Settings, cx);
    }

    pub(super) fn on_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sidebar_collapsed(cx);
    }

    pub(super) fn on_toggle_split_view(
        &mut self,
        _: &ToggleSplitView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if self.active_tab != ActiveTab::Processes {
            self.set_active_tab(ActiveTab::Processes, cx);
        }
        self.toggle_split_view(window, cx);
    }

    pub(super) fn on_cycle_theme(
        &mut self,
        _: &CycleThemeStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = match self.prefs.theme.style {
            ThemeStyle::Antigravity => ThemeStyle::TaskManager,
            ThemeStyle::TaskManager => ThemeStyle::Antigravity,
        };
        self.set_theme_style(next, window, cx);
    }

    pub(super) fn on_toggle_mode(
        &mut self,
        _: &ToggleColorMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_color_mode(window, cx);
    }

    pub(super) fn on_run_new_task(
        &mut self,
        _: &RunNewTaskAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_run_task_dialog(window, cx);
    }

    pub(super) fn on_open_file_lock_finder(
        &mut self,
        _: &OpenFileLockFinder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_lock_dialog(window, cx);
    }

    pub(super) fn on_toggle_always_on_top(
        &mut self,
        _: &ToggleAlwaysOnTop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_always_on_top(window, cx);
    }

    pub(super) fn on_open_native_taskmgr(
        &mut self,
        _: &OpenNativeTaskMgr,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_launch_native_taskmgr(window, cx);
    }

    pub(super) fn on_restart_as_admin(
        &mut self,
        _: &RestartAsAdmin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_restart_as_admin(window, cx);
    }

    pub(super) fn page_step_rows(window: &Window) -> usize {
        ((f32::from(window.viewport_size().height) - 210.0) / 34.0)
            .floor()
            .max(5.0) as usize
    }

    pub(super) fn step_active_list_selection(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        let strategy = if delta <= 0 {
            ScrollStrategy::Top
        } else {
            ScrollStrategy::Bottom
        };
        match self.active_tab {
            ActiveTab::Processes if !self.prefs.less_details => {
                self.ensure_projected();
                let current_idx = self.selected_group_key.as_deref().and_then(|gk| {
                    self.projected.rows.iter().position(|r| {
                        matches!(r, ProcessDisplayRow::GroupHeader { group_key, .. } if group_key == gk)
                    })
                }).or_else(|| {
                    self.selected_process.and_then(|pk| {
                        self.projected.rows.iter().position(|r| match r {
                            ProcessDisplayRow::Process { index, .. } => self
                                .snapshot
                                .processes
                                .get(*index)
                                .is_some_and(|p| p.key() == pk),
                            _ => false,
                        })
                    })
                });
                let next =
                    step_selectable_index(self.projected.rows.len(), current_idx, delta, |i| {
                        matches!(
                            self.projected.rows.get(i),
                            Some(
                                ProcessDisplayRow::GroupHeader { .. }
                                    | ProcessDisplayRow::Process { .. }
                            )
                        )
                    });
                if let Some(idx) = next {
                    match &self.projected.rows[idx] {
                        ProcessDisplayRow::GroupHeader {
                            representative_index,
                            group_key,
                            ..
                        } => {
                            if let Some(p) = self.snapshot.processes.get(*representative_index) {
                                let pk = p.key();
                                let pid = p.pid;
                                let gk = group_key.clone();
                                self.select_process_row(
                                    Some(pk),
                                    Some(pid),
                                    Some(gk),
                                    Some(idx),
                                    cx,
                                );
                            }
                        }
                        ProcessDisplayRow::Process { index, .. } => {
                            if let Some(p) = self.snapshot.processes.get(*index) {
                                let pk = p.key();
                                let pid = p.pid;
                                self.select_process_row(Some(pk), Some(pid), None, Some(idx), cx);
                            }
                        }
                        _ => {}
                    }
                    self.scroll_handle.scroll_to_item(idx, strategy);
                }
            }
            ActiveTab::Details => {
                let indices = views::extra_tabs::sorted_filtered_details_indices(
                    &self.snapshot.processes,
                    self.extra_search_query.as_ref(),
                    self.details_sort,
                );
                let current_idx = self.selected_process.and_then(|pk| {
                    indices.iter().position(|&proc_i| {
                        self.snapshot
                            .processes
                            .get(proc_i)
                            .is_some_and(|p| p.key() == pk)
                    })
                });
                if let Some(next_pos) =
                    step_selectable_index(indices.len(), current_idx, delta, |_| true)
                    && let Some(proc) = self.snapshot.processes.get(indices[next_pos])
                {
                    let pk = proc.key();
                    let pid = proc.pid;
                    self.select_process_row(Some(pk), Some(pid), None, None, cx);
                    self.details_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                }
            }
            ActiveTab::Services => {
                let services = views::extra_tabs::sorted_filtered_services(
                    self.services_list.as_deref(),
                    self.services_filter,
                    self.extra_search_query.as_ref(),
                );
                let current_idx = self
                    .selected_service_name
                    .as_deref()
                    .and_then(|nm| services.iter().position(|sv| sv.name == nm));
                if let Some(next_pos) =
                    step_selectable_index(services.len(), current_idx, delta, |_| true)
                {
                    self.selected_service_name = Some(services[next_pos].name.clone());
                    self.services_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                    cx.notify();
                }
            }
            ActiveTab::Startup => {
                let entries = views::extra_tabs::filtered_startup_entries(
                    self.startup_entries.as_deref(),
                    self.extra_search_query.as_ref(),
                );
                let current_idx = self.selected_startup_key.as_ref().and_then(|(src, nm)| {
                    entries
                        .iter()
                        .position(|e| e.source == *src && e.name == *nm)
                });
                if let Some(next_pos) =
                    step_selectable_index(entries.len(), current_idx, delta, |_| true)
                {
                    let entry = &entries[next_pos];
                    self.selected_startup_key = Some((entry.source, entry.name.clone()));
                    self.startup_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                    cx.notify();
                }
            }
            ActiveTab::Users => {
                let s = tr(self.prefs.language);
                let (_, rows) = views::extra_tabs::visible_user_rows(
                    &self.snapshot.processes,
                    &self.snapshot.gpu.per_process_gpu_percent,
                    self.extra_search_query.as_ref(),
                    &self.expanded_users,
                    s.users_unknown,
                );
                let current_idx = self.selected_process.and_then(|pk| {
                    rows.iter().position(|r| match r {
                        views::extra_tabs::UserDisplayRow::Process(proc_i) => self
                            .snapshot
                            .processes
                            .get(*proc_i)
                            .is_some_and(|p| p.key() == pk),
                        _ => false,
                    })
                });
                if let Some(next_pos) = step_selectable_index(rows.len(), current_idx, delta, |i| {
                    matches!(
                        rows.get(i),
                        Some(views::extra_tabs::UserDisplayRow::Process(_))
                    )
                }) && let views::extra_tabs::UserDisplayRow::Process(proc_i) = rows[next_pos]
                    && let Some(proc) = self.snapshot.processes.get(proc_i)
                {
                    let pk = proc.key();
                    let pid = proc.pid;
                    self.select_process_row(Some(pk), Some(pid), None, None, cx);
                    self.users_scroll_handle.scroll_to_item(next_pos, strategy);
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_nav_up(&mut self, _: &NavUp, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(-1, window, cx);
    }

    pub(super) fn on_nav_down(&mut self, _: &NavDown, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(1, window, cx);
    }

    pub(super) fn on_nav_page_up(
        &mut self,
        _: &NavPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = Self::page_step_rows(window) as isize;
        self.step_active_list_selection(-step, window, cx);
    }

    pub(super) fn on_nav_page_down(
        &mut self,
        _: &NavPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = Self::page_step_rows(window) as isize;
        self.step_active_list_selection(step, window, cx);
    }

    pub(super) fn on_nav_home(&mut self, _: &NavHome, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(isize::MIN, window, cx);
    }

    pub(super) fn on_nav_end(&mut self, _: &NavEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(isize::MAX, window, cx);
    }

    pub(super) fn set_selected_node_expanded(
        &mut self,
        want_expanded: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_tab != ActiveTab::Processes || self.prefs.less_details {
            return;
        }
        if let Some(gk) = self.selected_group_key.clone() {
            let currently_expanded = self.expanded_groups.contains(&gk);
            if currently_expanded != want_expanded {
                self.toggle_group_expanded(gk, cx);
            }
            return;
        }
        if self.view_mode == ProcessViewMode::Tree
            && let Some(pk) = self.selected_process
        {
            self.ensure_projected();
            let has_children = self.projected.rows.iter().any(|r| {
                matches!(r, ProcessDisplayRow::Process { index, has_children: true, .. }
                    if self.snapshot.processes.get(*index).is_some_and(|p| p.key() == pk))
            });
            if has_children {
                let is_collapsed = self.collapsed_tree_nodes.contains(&pk);
                if is_collapsed == want_expanded {
                    self.toggle_tree_node(pk, cx);
                }
            }
        }
    }

    pub(super) fn on_nav_collapse(
        &mut self,
        _: &NavCollapse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.set_selected_node_expanded(false, cx);
    }

    pub(super) fn on_nav_expand(
        &mut self,
        _: &NavExpand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.set_selected_node_expanded(true, cx);
    }

    pub(super) fn on_nav_activate(
        &mut self,
        _: &NavActivate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        if self.active_tab == ActiveTab::Processes && !self.prefs.less_details {
            if let Some(gk) = self.selected_group_key.clone() {
                self.toggle_group_expanded(gk, cx);
            } else {
                self.inspect_selected_process(cx);
            }
        } else if matches!(self.active_tab, ActiveTab::Details | ActiveTab::Users)
            && self.selected_process.is_some()
        {
            self.active_tab = ActiveTab::Processes;
            self.inspect_selected_process(cx);
        }
    }

    pub(super) fn on_copy_selection(
        &mut self,
        _: &CopySelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        let s = tr(self.prefs.language);
        let summary = match self.active_tab {
            ActiveTab::Services => {
                let Some(name) = self.selected_service_name.as_deref() else {
                    return;
                };
                let Some(sv) = self
                    .services_list
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|sv| sv.name == name)
                else {
                    return;
                };
                let pid_str = sv
                    .pid
                    .map(|pid| format!("PID {pid}"))
                    .unwrap_or_else(|| "—".to_string());
                format!(
                    "{} | {} | {:?} | {pid_str}",
                    sv.name, sv.display_name, sv.state
                )
            }
            ActiveTab::Startup => {
                let Some((src, name)) = self.selected_startup_key.as_ref() else {
                    return;
                };
                let Some(entry) = self
                    .startup_entries
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|e| e.source == *src && e.name == *name)
                else {
                    return;
                };
                format!("{} | {} | {}", entry.name, entry.publisher, entry.command)
            }
            _ => {
                let Some(proc) = self.selected_process_info() else {
                    return;
                };
                let path = proc
                    .metadata
                    .as_deref()
                    .and_then(|m| m.exe_path.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| proc.name.to_string());
                format!(
                    "{} (PID {}) | {} | CPU {:.1}% | MEM {} | {path}",
                    proc.display_name(),
                    proc.pid,
                    status_label_i18n(proc.status, self.prefs.language),
                    proc.cpu_percent,
                    format_bytes(proc.memory_private_bytes),
                )
            }
        };
        cx.write_to_clipboard(ClipboardItem::new_string(summary));
        self.notify_subtle_info(s.notif_copied_process_row, window, cx);
    }

    pub(super) fn on_kill_tree_selected(
        &mut self,
        _: &KillProcessTreeSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.active_tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        ) || window.has_active_dialog(cx)
            || window.has_focused_input(cx)
        {
            return;
        }
        if let Some(proc) = self.selected_process_info().cloned() {
            self.action_kill_tree(proc.pid, proc.name.to_string(), window, cx);
        }
    }

    pub(super) fn on_export_current_table(
        &mut self,
        _: &ExportCurrentTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let scope = match self.active_tab {
            ActiveTab::Details => ExportScope::Details,
            ActiveTab::Services => ExportScope::Services,
            _ => ExportScope::Processes,
        };
        self.action_export_table(scope, ExportFormat::Csv, window, cx);
    }

    pub(super) fn on_show_shortcuts_help(
        &mut self,
        _: &ShowShortcutsHelp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.open_shortcuts_dialog(window, cx);
    }
}
