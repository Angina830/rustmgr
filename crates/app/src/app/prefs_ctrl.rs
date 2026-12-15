use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, SharedString, Window, WindowBounds, px};
use rustc_hash::FxHashMap;
use sys_core::inspector::parse_port_query;
use sys_core::poller::CollectorDemand;
use sys_core::process::metadata::get_or_request_icon_for_path;
use sys_core::process::{
    ProcessInfo, ProcessKey, ProcessSortColumn, SortDirection, get_priority,
    set_current_process_windows_topmost,
};
use sys_core::win32::privilege::is_current_process_main_window_iconic;
use sys_core::{clear_signature_cache, trim_process_working_set};

use crate::i18n::{Language, tr};
use crate::process_model::{
    PinnedTarget, ProcessProjectionInput, ProcessQuickFilter, ProcessViewMode, UiSortColumn,
    find_target_row_index, project_process_rows,
};
use crate::theme::{
    ColorMode, ProcessColumnVisibility, ProcessColumnWidths, SavedWindowGeometry, ThemePalette,
    ThemeStyle,
};

use super::*;

/// Computes the visibility-gated [`CollectorDemand`] for a given UI state.
#[must_use]
pub(crate) fn collector_demand_for_state(
    minimized: bool,
    active_tab: ActiveTab,
    split_view: bool,
    less_details: bool,
    gpu_col_visible: bool,
) -> CollectorDemand {
    if minimized {
        return CollectorDemand::minimized();
    }
    let perf_visible = !less_details
        && (active_tab == ActiveTab::Performance
            || (active_tab == ActiveTab::Processes && split_view));
    let proc_gpu_col = !less_details && active_tab == ActiveTab::Processes && gpu_col_visible;
    CollectorDemand {
        minimized: false,
        cpu_pdh: perf_visible,
        disk_pdh: perf_visible,
        gpu_pdh: perf_visible || proc_gpu_col,
        gpu_dxgi: perf_visible,
        network: perf_visible,
        perf_history: perf_visible,
        app_history: !less_details && active_tab == ActiveTab::AppHistory,
    }
}

pub(super) fn demand_for_prefs(
    prefs: &AppPreferences,
    active_tab: ActiveTab,
    minimized: bool,
) -> CollectorDemand {
    collector_demand_for_state(
        minimized,
        active_tab,
        prefs.split_view,
        prefs.less_details,
        prefs.visible_columns.gpu,
    )
}

impl RustMgrApp {
    /// Returns the active visibility-gated [`CollectorDemand`] for this window.
    #[must_use]
    pub(crate) fn compute_collector_demand(&self) -> CollectorDemand {
        demand_for_prefs(
            &self.prefs,
            self.active_tab,
            self.window_minimized_or_hidden,
        )
    }

    /// Pushes the latest visibility-gated [`CollectorDemand`] to the background poller.
    pub(crate) fn sync_collector_demand(&mut self) {
        self.poller.set_demand(self.compute_collector_demand());
    }
    #[must_use]
    pub(crate) fn effective_paused(&self) -> bool {
        self.is_paused || self.ctrl_freeze_active
    }

    pub(crate) fn clear_ctrl_freeze(&mut self, cx: &mut Context<Self>) {
        if !self.ctrl_freeze_active && self.pending_snapshot_during_ctrl.is_none() {
            return;
        }
        self.ctrl_freeze_active = false;
        if let Some(pending) = self.pending_snapshot_during_ctrl.take() {
            self.apply_incoming_snapshot(pending, cx);
        }
        cx.notify();
    }

    /// Returns whether category grouping (`Apps` / `Background` / `Windows`) is currently active.
    #[must_use]
    pub(crate) fn effective_group_by_type(&self) -> bool {
        effective_group_by_type_for_sort(
            self.prefs.group_by_type,
            self.group_by_type_override,
            self.sort_column,
        )
    }

    /// Recomputes cached process rows only when underlying data, sorting, search, or animations changed.
    pub(crate) fn ensure_projected(&mut self) {
        if !self.projected_dirty && self.group_anims.is_empty() && self.exiting_flashes.is_empty() {
            return;
        }

        // Advance active group expand/collapse animations and prune finished entries.
        let mut group_progress: FxHashMap<String, f32> = FxHashMap::default();
        self.group_anims.retain(|key, anim| {
            let v = anim.value();
            let active = anim.is_active();
            if active {
                group_progress.insert(key.clone(), v);
            }
            active
        });

        let exiting_rows = self.active_exiting_rows();
        let group_by_type = self.effective_group_by_type();
        let pinned_ref = if self.prefs.keep_selected_in_place {
            self.pinned_anchor.as_ref().map(|(t, idx)| (t, *idx))
        } else {
            None
        };

        let port_match_pids = parse_port_query(self.search_query.as_ref()).and_then(|port| {
            self.port_search_cache
                .as_ref()
                .filter(|(cached_port, _)| *cached_port == port)
                .map(|(_, pids)| pids)
        });

        self.projected = project_process_rows(
            ProcessProjectionInput {
                processes: &self.snapshot.processes,
                per_process_gpu: &self.snapshot.gpu.per_process_gpu_percent,
                view_mode: self.view_mode,
                sort_column: self.sort_column,
                sort_direction: self.sort_direction,
                search_query: self.search_query.as_ref(),
                port_match_pids,
                quick_filter: self.quick_filter,
                exiting_rows: &exiting_rows,
                expanded_groups: &self.expanded_groups,
                group_anim_progress: &group_progress,
                collapsed_tree_nodes: &self.collapsed_tree_nodes,
                group_by_type,
                exclude_idle_process: true,
                pinned_anchor: pinned_ref,
            },
            &mut self.searcher,
        );

        // Keep pinned anchor synchronized with actual resulting index if constrained by section bounds.
        if let Some((target, _)) = &self.pinned_anchor
            && let Some(actual_idx) =
                find_target_row_index(&self.projected.rows, &self.snapshot.processes, target)
        {
            self.pinned_anchor = Some((target.clone(), actual_idx));
        }

        self.projected_dirty = false;
    }

    /// Looks up the currently selected [`ProcessInfo`] in the active snapshot.
    #[must_use]
    pub(crate) fn selected_process_info(&self) -> Option<&ProcessInfo> {
        let key = self.selected_process?;
        self.snapshot.processes.iter().find(|p| p.key() == key)
    }

    /// Selects a process row or grouped executable header, updating pinned anchor and inspector motion.
    pub(crate) fn select_process_row(
        &mut self,
        key: Option<ProcessKey>,
        pid: Option<u32>,
        group_key: Option<String>,
        row_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if key.is_none() && self.selected_process.is_some() {
            self.closing_inspector_snapshot = self.selected_process_info().cloned();
        }
        self.selected_process = key;
        self.selected_group_key = group_key.clone();
        self.selected_priority = None;

        if let Some(info) = self.selected_process_info().cloned() {
            self.closing_inspector_snapshot = Some(info);
        }

        let target = group_key
            .map(PinnedTarget::Group)
            .or_else(|| key.map(PinnedTarget::Process));
        if self.prefs.keep_selected_in_place {
            if let Some(t) = target {
                let idx = row_idx
                    .or_else(|| {
                        find_target_row_index(&self.projected.rows, &self.snapshot.processes, &t)
                    })
                    .unwrap_or(0);
                self.pinned_anchor = Some((t, idx));
            } else {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }

        let want_inspector = self.prefs.show_process_inspector && self.selected_process.is_some();
        self.inspector_anim
            .animate_to(if want_inspector { 1.0 } else { 0.0 }, MOTION_DURATION_MS);
        self.sync_inspector_for_selection(cx);
        cx.notify();

        if let Some(pid) = pid {
            cx.spawn(async move |this, cx| {
                let prio = cx
                    .background_executor()
                    .spawn(async move { get_priority(pid).ok() })
                    .await;
                if let Some(prio) = prio {
                    let _ = this.update(cx, |app, cx| {
                        if app.selected_process.is_some_and(|k| k.pid == pid) {
                            app.selected_priority = Some((pid, prio));
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }

    /// Starts an interactive column width drag operation.
    pub(crate) fn begin_column_resize(
        &mut self,
        col: ResizableColumn,
        start_x: f32,
        start_width: f32,
        cx: &mut Context<Self>,
    ) {
        self.resizing_column = Some((col, start_x, start_width));
        self.prefs.column_widths_customized = true;
        cx.notify();
    }

    /// Resets a single column back to its default width.
    pub(crate) fn reset_single_column_width(
        &mut self,
        col: ResizableColumn,
        cx: &mut Context<Self>,
    ) {
        let def = ProcessColumnWidths::default();
        match col {
            ResizableColumn::Name => self.prefs.column_widths.name = def.name,
            ResizableColumn::Pid => self.prefs.column_widths.pid = def.pid,
            ResizableColumn::Status => self.prefs.column_widths.status = def.status,
            ResizableColumn::Cpu => self.prefs.column_widths.cpu = def.cpu,
            ResizableColumn::Memory => self.prefs.column_widths.memory = def.memory,
            ResizableColumn::Disk => self.prefs.column_widths.disk = def.disk,
            ResizableColumn::Gpu => self.prefs.column_widths.gpu = def.gpu,
            ResizableColumn::Threads => self.prefs.column_widths.threads = def.threads,
        }
        self.prefs
            .column_widths
            .clamp_for_language(self.prefs.language);
        self.prefs.save();
        cx.notify();
    }

    /// Resets all process table columns back to their default widths.
    pub(crate) fn reset_all_column_widths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.column_widths = ProcessColumnWidths::default();
        self.prefs
            .column_widths
            .clamp_for_language(self.prefs.language);
        self.prefs.column_widths_customized = false;
        self.prefs.save();
        self.notify_info(tr(self.prefs.language).notif_columns_reset, window, cx);
        cx.notify();
    }

    pub(crate) fn set_active_tab(&mut self, tab: ActiveTab, cx: &mut Context<Self>) {
        let mut prefs_changed = false;
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
            prefs_changed = true;
        }
        if self.active_tab != tab {
            let prev = self.active_tab;
            self.cancel_all_smooth_scrolls();
            if !matches!(
                tab,
                ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
            ) {
                self.clear_ctrl_freeze(cx);
            }
            if !self.extra_search_query.is_empty() {
                self.extra_search_query = SharedString::default();
                self.extra_search_clear_pending = true;
            }

            if prev == ActiveTab::Startup {
                self.startup_entries = None;
            }
            if prev == ActiveTab::Services {
                self.services_list = None;
            }
            if (prev == ActiveTab::Performance && !self.prefs.split_view)
                || (prev == ActiveTab::Processes && tab != ActiveTab::Performance)
            {
                self.perf_chart_cache = PerfChartCache::default();
            }

            self.active_tab = tab;

            if matches!(
                tab,
                ActiveTab::Performance
                    | ActiveTab::AppHistory
                    | ActiveTab::Startup
                    | ActiveTab::Services
                    | ActiveTab::Settings
            ) {
                self.projected.rows.clear();
                self.projected.rows.shrink_to_fit();
                self.projected_dirty = true;
                self.exiting_flashes.clear();
                self.exiting_flashes.shrink_to_fit();
                self.spawn_flashes.clear();
                self.spawn_flashes.shrink_to_fit();
                self.closing_inspector_snapshot = None;
                self.inspector.release_all_payloads();
                clear_signature_cache();
                cx.background_executor()
                    .spawn(async {
                        trim_process_working_set();
                    })
                    .detach();
            }

            self.sync_collector_demand();
            if matches!(
                tab,
                ActiveTab::Performance
                    | ActiveTab::Processes
                    | ActiveTab::Details
                    | ActiveTab::Users
                    | ActiveTab::AppHistory
            ) {
                self.poller.refresh_now();
            }

            if tab == ActiveTab::Startup && self.startup_entries.is_none() {
                self.refresh_startup_entries(cx);
            } else if tab == ActiveTab::Services && self.services_list.is_none() {
                self.refresh_services_list(cx);
            } else if tab == ActiveTab::Settings {
                self.refresh_system_integration_status(cx);
            }
            cx.notify();
        } else if prefs_changed {
            self.sync_collector_demand();
            self.poller.refresh_now();
            cx.notify();
        }
    }

    pub(crate) fn set_theme_style(
        &mut self,
        style: ThemeStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.theme.style == style {
            return;
        }
        self.prefs.theme.style = style;
        self.apply_theme(window, cx);
    }

    pub(crate) fn set_color_mode(
        &mut self,
        mode: ColorMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.theme.mode == mode {
            return;
        }
        self.prefs.theme.mode = mode;
        self.apply_theme(window, cx);
    }

    pub(crate) fn toggle_color_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.prefs.theme.mode.toggle();
        self.set_color_mode(next, window, cx);
    }

    pub(crate) fn set_language(
        &mut self,
        lang: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.language == lang {
            return;
        }
        self.prefs.language = lang;
        self.prefs.column_widths.clamp_for_language(lang);
        self.prefs.save();
        let placeholder = tr(lang).search_placeholder;
        self.search_input
            .update(cx, |inp, cx| inp.set_placeholder(placeholder, window, cx));
        self.extra_search_input
            .update(cx, |inp, cx| inp.set_placeholder(placeholder, window, cx));
        window.set_window_title(&window_title_for_elevation(self.is_elevated, lang));
        self.sync_tray_menu();
        self.update_tray_tooltip();
        window.refresh();
        cx.notify();
    }

    pub(super) fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev_bg = self.palette.window_background;
        self.palette = ThemePalette::for_theme(self.prefs.theme);
        self.palette.apply_to_gpui_theme(cx);
        if self.palette.window_background != prev_bg {
            window.set_background_appearance(self.palette.window_background);
        }
        self.prefs.save();
        window.refresh();
        cx.notify();
    }

    pub(crate) fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.is_paused == paused {
            return;
        }
        self.is_paused = paused;
        self.poller.set_paused(self.is_paused);
        if !paused {
            self.last_tick_at = Instant::now();
        }
        cx.notify();
    }

    pub(crate) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.set_paused(!self.is_paused, cx);
    }

    /// Toggles Eco 1 FPS chart mode (1000ms snapped updates without 20–30 FPS animation loops).
    pub(crate) fn set_eco_charts_1fps(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.eco_charts_1fps == enabled {
            return;
        }
        self.prefs.eco_charts_1fps = enabled;
        self.prefs.save();
        let seq = self.snapshot.sequence as f64;
        self.chart_last_frame_at = Instant::now();
        if enabled {
            self.chart_scroll_head = seq;
            self.perf_chart_cache.sync_from(&self.snapshot);
            self.last_eco_chart_sync = Instant::now();
        } else {
            self.chart_scroll_head = (seq - 1.0).max(0.0);
        }
        cx.notify();
    }

    pub(crate) fn set_poll_interval(
        &mut self,
        ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.poll_interval_ms == ms {
            return;
        }
        self.prefs.poll_interval_ms = ms;
        self.tick_interval_ms = ms as f32;
        self.poller.set_interval(Duration::from_millis(ms));
        self.prefs.save();
        self.notify_info(format!("{:.1}s", ms as f64 / 1000.0), window, cx);
        cx.notify();
    }

    pub(crate) fn cycle_poll_interval(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let idx = UPDATE_SPEEDS_MS
            .iter()
            .position(|&(ms, _)| ms == self.prefs.poll_interval_ms)
            .unwrap_or(1);
        let next_ms = UPDATE_SPEEDS_MS[(idx + 1) % UPDATE_SPEEDS_MS.len()].0;
        self.set_poll_interval(next_ms, window, cx);
    }

    pub(crate) fn toggle_sidebar_collapsed(&mut self, cx: &mut Context<Self>) {
        let next = !self.prefs.sidebar_collapsed;
        self.set_sidebar_collapsed(next, cx);
    }

    pub(crate) fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.prefs.sidebar_collapsed == collapsed {
            return;
        }
        self.prefs.sidebar_collapsed = collapsed;
        self.prefs.save();
        let target_w = if collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_EXPANDED_WIDTH
        };
        self.sidebar_width_anim
            .animate_to(target_w, MOTION_DURATION_MS);
        cx.notify();
    }

    /// Returns whether the Split View compact Performance pane is currently visible beside Processes.
    #[must_use]
    pub(crate) fn is_split_performance_visible(&self, viewport_w: f32) -> bool {
        let inspector_covering = self.inspector_anim.value() > 0.01
            && (self.selected_process.is_some() || self.closing_inspector_snapshot.is_some());
        self.active_tab == ActiveTab::Processes
            && !self.prefs.less_details
            && self.prefs.split_view
            && crate::views::performance::split_view_fits(viewport_w)
            && !inspector_covering
    }

    /// Returns whether live Performance oscilloscope charts are currently visible (full tab or Split View).
    #[must_use]
    pub(crate) fn is_performance_visible(&self, viewport_w: f32) -> bool {
        (self.active_tab == ActiveTab::Performance && !self.prefs.less_details)
            || self.is_split_performance_visible(viewport_w)
    }

    pub(crate) fn toggle_split_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.prefs.split_view;
        self.set_split_view(next, window, cx);
    }

    /// Starts an interactive Split View pane width drag operation.
    pub(crate) fn begin_split_pane_resize(
        &mut self,
        start_x: f32,
        start_width: f32,
        cx: &mut Context<Self>,
    ) {
        self.resizing_split_pane = Some((start_x, start_width));
        cx.notify();
    }

    /// Resets the Split View right pane width back to automatic responsive sizing.
    pub(crate) fn reset_split_pane_width(&mut self, cx: &mut Context<Self>) {
        self.prefs.split_pane_width = None;
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_split_view(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.split_view == enabled {
            return;
        }
        self.prefs.split_view = enabled;
        self.prefs.save();
        if enabled {
            if !window.is_maximized() && !window.is_fullscreen() {
                let current_w = f32::from(window.viewport_size().width);
                let current_h = window.viewport_size().height;
                let display_bounds = window.display(cx).map(|d| d.bounds());
                let display_w = display_bounds.map(|b| f32::from(b.size.width));
                let avail_right =
                    display_bounds.map(|b| f32::from(b.right() - window.bounds().origin.x));
                if let Some(target_w) = crate::views::performance::split_view_expand_target_width(
                    current_w,
                    self.prefs.split_pane_width.map(f32::from),
                    display_w,
                    avail_right,
                ) {
                    self.split_view_restore_width.get_or_insert(current_w);
                    window.resize(gpui::size(px(target_w), current_h));
                    self.last_viewport_width = target_w;
                }
            }
            // If an inspector drawer is currently covering the right slot on Processes, clear the
            // transient selection so the newly enabled Split View appears immediately; selecting a
            // process later still opens the Inspector temporarily over the Performance pane.
            if self.active_tab == ActiveTab::Processes
                && self.prefs.show_process_inspector
                && self.selected_process.is_some()
            {
                self.selected_process = None;
                self.selected_group_key = None;
                self.selected_priority = None;
                self.pinned_anchor = None;
                self.closing_inspector_snapshot = None;
                self.inspector_anim = ScalarAnim::stationary(0.0);
            }
            self.perf_chart_cache.sync_from(&self.snapshot);
        } else {
            self.resizing_split_pane = None;
            if self.active_tab != ActiveTab::Performance {
                self.perf_chart_cache = PerfChartCache::default();
            }
            if let Some(orig_w) = self.split_view_restore_width.take()
                && !window.is_maximized()
                && !window.is_fullscreen()
            {
                window.resize(gpui::size(px(orig_w), window.viewport_size().height));
                self.last_viewport_width = orig_w;
            }
        }
        self.sync_collector_demand();
        if enabled {
            self.poller.refresh_now();
        }
        cx.notify();
    }

    pub(crate) fn set_show_inspector(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.prefs.show_process_inspector == show {
            return;
        }
        self.prefs.show_process_inspector = show;
        self.prefs.save();
        if !show && let Some(info) = self.selected_process_info().cloned() {
            self.closing_inspector_snapshot = Some(info);
        }
        let target = if show && self.selected_process.is_some() {
            1.0
        } else {
            0.0
        };
        self.inspector_anim.animate_to(target, MOTION_DURATION_MS);
        if show && self.selected_process.is_some() {
            self.sync_inspector_for_selection(cx);
        }
        cx.notify();
    }

    // --- Phase 3: Port Search & Deep Process Inspector Background Loaders ---

    /// Resolves a process's GPUI `RenderImage` icon, requesting lazy background STA extraction
    /// via `sys_core::process::metadata` only when the row is actually rendered on screen.
    pub(crate) fn resolve_process_icon(
        &mut self,
        proc: &ProcessInfo,
        window: &mut Window,
    ) -> Option<Arc<gpui::RenderImage>> {
        let meta = proc.metadata.as_deref()?;
        if let Some(ic) = meta.icon.as_ref() {
            return self.icon_cache.get_or_insert(ic, window);
        }
        let exe_path = meta.exe_path.as_deref()?;
        let ic = get_or_request_icon_for_path(exe_path)?;
        self.icon_cache.get_or_insert(&ic, window)
    }

    pub(crate) fn set_keep_selected_in_place(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.prefs.keep_selected_in_place == keep {
            return;
        }
        self.prefs.keep_selected_in_place = keep;
        self.prefs.save();
        if keep {
            let target = self
                .selected_group_key
                .clone()
                .map(PinnedTarget::Group)
                .or_else(|| self.selected_process.map(PinnedTarget::Process));
            if let Some(t) = target
                && let Some(idx) =
                    find_target_row_index(&self.projected.rows, &self.snapshot.processes, &t)
            {
                self.pinned_anchor = Some((t, idx));
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn set_group_by_type(&mut self, group_by_type: bool, cx: &mut Context<Self>) {
        if self.prefs.group_by_type == group_by_type
            && self.effective_group_by_type() == group_by_type
        {
            return;
        }
        self.prefs.group_by_type = group_by_type;
        self.prefs.save();
        self.group_by_type_override = Some(group_by_type);
        self.pinned_anchor = None;
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_toolbar_group_by_type(&mut self, cx: &mut Context<Self>) {
        let next = !self.effective_group_by_type();
        self.set_group_by_type(next, cx);
    }

    pub(crate) fn set_less_details(&mut self, less: bool, cx: &mut Context<Self>) {
        if self.prefs.less_details == less {
            return;
        }
        self.cancel_all_smooth_scrolls();
        self.prefs.less_details = less;
        if less {
            self.active_tab = ActiveTab::Processes;
            self.perf_chart_cache = PerfChartCache::default();
        }
        self.prefs.save();
        self.sync_collector_demand();
        if !less {
            self.poller.refresh_now();
        }
        cx.notify();
    }

    pub(crate) fn set_always_on_top(
        &mut self,
        topmost: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.always_on_top == topmost {
            return;
        }
        match set_current_process_windows_topmost(topmost) {
            Ok(()) => {
                self.prefs.always_on_top = topmost;
                self.prefs.save();
                self.sync_tray_menu();
                cx.notify();
            }
            Err(err) => {
                self.notify_error(err.to_string(), window, cx);
            }
        }
    }

    pub(crate) fn set_quick_filter(&mut self, filter: ProcessQuickFilter, cx: &mut Context<Self>) {
        if self.quick_filter == filter {
            return;
        }
        self.quick_filter = filter;
        self.pinned_anchor = None;
        self.projected_dirty = true;
        self.reset_process_scroll_to_top();
        cx.notify();
    }

    pub(crate) fn toggle_column_visibility(
        &mut self,
        col: ToggleableColumn,
        cx: &mut Context<Self>,
    ) {
        match col {
            ToggleableColumn::Pid => {
                self.prefs.visible_columns.pid = !self.prefs.visible_columns.pid
            }
            ToggleableColumn::Status => {
                self.prefs.visible_columns.status = !self.prefs.visible_columns.status
            }
            ToggleableColumn::Cpu => {
                self.prefs.visible_columns.cpu = !self.prefs.visible_columns.cpu
            }
            ToggleableColumn::Memory => {
                self.prefs.visible_columns.memory = !self.prefs.visible_columns.memory
            }
            ToggleableColumn::Disk => {
                self.prefs.visible_columns.disk = !self.prefs.visible_columns.disk
            }
            ToggleableColumn::Gpu => {
                self.prefs.visible_columns.gpu = !self.prefs.visible_columns.gpu
            }
            ToggleableColumn::Threads => {
                self.prefs.visible_columns.threads = !self.prefs.visible_columns.threads
            }
        }
        self.prefs.save();
        self.sync_collector_demand();
        if col == ToggleableColumn::Gpu && self.prefs.visible_columns.gpu {
            self.poller.refresh_now();
        }
        cx.notify();
    }

    pub(crate) fn reset_column_visibility(&mut self, cx: &mut Context<Self>) {
        self.prefs.visible_columns = ProcessColumnVisibility::default();
        self.prefs.save();
        self.sync_collector_demand();
        self.poller.refresh_now();
        cx.notify();
    }

    pub(crate) fn set_show_tray_icon(
        &mut self,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.show_tray_icon == enabled {
            return;
        }
        self.prefs.show_tray_icon = enabled;
        self.prefs.save();
        self.sync_tray_controller(window, cx);
        cx.notify();
    }

    pub(crate) fn set_minimize_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.minimize_to_tray == enabled {
            return;
        }
        self.prefs.minimize_to_tray = enabled;
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_highlight_process_lifecycle(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.highlight_process_lifecycle == enabled {
            return;
        }
        self.prefs.highlight_process_lifecycle = enabled;
        if !enabled {
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
            self.projected_dirty = true;
        }
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_remember_window_geometry(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.remember_window_geometry == enabled {
            return;
        }
        self.prefs.remember_window_geometry = enabled;
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn save_session_state(&mut self, window: &Window) {
        if !self.prefs.remember_window_geometry {
            return;
        }
        if !is_current_process_main_window_iconic() {
            let wb = window.window_bounds();
            let (b, maximized) = match wb {
                WindowBounds::Windowed(b) => (b, false),
                WindowBounds::Maximized(b) => (b, true),
                WindowBounds::Fullscreen(b) => (b, window.is_maximized()),
            };
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            if w >= 400.0 && h >= 250.0 {
                self.prefs.window_geometry = Some(SavedWindowGeometry {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: w,
                    height: h,
                    maximized,
                });
            }
        }
        self.prefs.last_tab_slug = Some(self.active_tab.cli_slug().to_string());
        self.prefs.last_view_mode = Some(self.view_mode.slug().to_string());
        self.prefs.save();
    }

    pub(crate) fn toggle_always_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.prefs.always_on_top;
        self.set_always_on_top(next, window, cx);
    }

    pub(crate) fn set_sort(&mut self, col: UiSortColumn, cx: &mut Context<Self>) {
        if self.sort_column == col {
            self.sort_direction = match self.sort_direction {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => SortDirection::Ascending,
            };
        } else {
            self.sort_column = col;
            self.sort_direction = match col {
                UiSortColumn::Core(ProcessSortColumn::Name | ProcessSortColumn::Pid) => {
                    SortDirection::Ascending
                }
                _ => SortDirection::Descending,
            };
        }
        self.pinned_anchor = None;
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn set_app_history_sort(&mut self, col: AppHistorySort, cx: &mut Context<Self>) {
        let (cur_col, cur_dir) = self.app_history_sort;
        if cur_col == col {
            self.app_history_sort = (
                col,
                match cur_dir {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            );
        } else {
            let dir = match col {
                AppHistorySort::Name => SortDirection::Ascending,
                _ => SortDirection::Descending,
            };
            self.app_history_sort = (col, dir);
        }
        cx.notify();
    }

    pub(crate) fn set_details_sort(&mut self, col: DetailsSort, cx: &mut Context<Self>) {
        let (cur_col, cur_dir) = self.details_sort;
        if cur_col == col {
            self.details_sort = (
                col,
                match cur_dir {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            );
        } else {
            let dir = match col {
                DetailsSort::Name | DetailsSort::Pid | DetailsSort::Status | DetailsSort::User => {
                    SortDirection::Ascending
                }
                _ => SortDirection::Descending,
            };
            self.details_sort = (col, dir);
        }
        cx.notify();
    }

    pub(crate) fn set_view_mode(
        &mut self,
        mode: ProcessViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleared_search = !self.search_query.is_empty();
        if cleared_search {
            self.search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search_query = SharedString::default();
            self.port_search_cache = None;
        }
        if self.view_mode != mode || cleared_search {
            self.view_mode = mode;
            self.pinned_anchor = None;
            self.projected_dirty = true;
            self.reset_process_scroll_to_top();
            cx.notify();
        }
    }

    pub(crate) fn toggle_group_expanded(&mut self, group_key: String, cx: &mut Context<Self>) {
        let now_expanded = if self.expanded_groups.remove(&group_key) {
            false
        } else {
            self.expanded_groups.insert(group_key.clone());
            true
        };
        let target = if now_expanded { 1.0 } else { 0.0 };
        let start = self
            .group_anims
            .get(&group_key)
            .map(ScalarAnim::value)
            .unwrap_or(if now_expanded { 0.0 } else { 1.0 });
        self.group_anims.insert(
            group_key.clone(),
            ScalarAnim::between(start, target, MOTION_DURATION_MS),
        );
        // Preserve `pinned_anchor` when expanding/collapsing the currently selected group so it
        // does not jump out from under the cursor! Only drop the pin if another group shifted above it.
        if let Some((PinnedTarget::Group(gk), _)) = &self.pinned_anchor {
            if gk != &group_key {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_tree_node(&mut self, key: ProcessKey, cx: &mut Context<Self>) {
        if !self.collapsed_tree_nodes.remove(&key) {
            self.collapsed_tree_nodes.insert(key);
        }
        if let Some((PinnedTarget::Process(pk), _)) = &self.pinned_anchor {
            if *pk != key {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    // --- Startup & Services background loaders ---
}
