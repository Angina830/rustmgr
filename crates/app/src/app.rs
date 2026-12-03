//! Root GPUI application entity wiring `sys-core` telemetry, process actions,
//! single-instance activation IPC, theme switching, and all views together.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton, Pixels,
    Point, Render, SharedString, Subscription, UniformListScrollHandle, Window, actions, div,
    prelude::*, px,
};
use rustc_hash::FxHashSet;
use sys_core::poller::{PollerConfig, TelemetryPoller};
use sys_core::process::{
    ProcessInfo, ProcessKey, ProcessPriority, ProcessSearcher, ProcessSortColumn, ProcessStatus,
    SortDirection, get_affinity, get_priority, kill_process, kill_process_tree, open_file_location,
    resume_process, set_affinity, set_efficiency_mode, set_priority, suspend_process,
};
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard};
use sys_core::snapshot::SystemSnapshot;

use crate::components::search_input::{SearchChanged, SearchInput, bind_search_input_keys};
use crate::format::{format_count, format_percent_int, priority_label};
use crate::icons::IconCache;
use crate::process_model::{
    ProcessProjectionInput, ProcessViewMode, ProjectedProcessList, UiSortColumn,
    project_process_rows,
};
use crate::theme::{AppPreferences, ThemePalette, ThemeStyle};
use crate::views;

actions!(
    rustmgr,
    [
        FocusSearch,
        DismissOrClear,
        RefreshNow,
        TogglePause,
        KillSelectedProcess,
        TabProcesses,
        TabPerformance,
        CycleThemeStyle,
        ToggleColorMode,
    ]
);

/// Registers all global application keybindings.
pub fn bind_app_keys(cx: &mut App) {
    bind_search_input_keys(cx);
    let ctx = Some("RustMgr");
    cx.bind_keys([
        KeyBinding::new("ctrl-f", FocusSearch, ctx),
        KeyBinding::new("escape", DismissOrClear, ctx),
        KeyBinding::new("f5", RefreshNow, ctx),
        KeyBinding::new("ctrl-p", TogglePause, ctx),
        KeyBinding::new("delete", KillSelectedProcess, ctx),
        KeyBinding::new("ctrl-1", TabProcesses, ctx),
        KeyBinding::new("ctrl-2", TabPerformance, ctx),
        KeyBinding::new("ctrl-shift-t", CycleThemeStyle, ctx),
        KeyBinding::new("ctrl-shift-d", ToggleColorMode, ctx),
    ]);
}

/// Primary sidebar navigation section (strictly Phases 0–2 implemented in `sys-core`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ActiveTab {
    #[default]
    Processes,
    Performance,
}

/// Selected subsystem inside the Performance dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PerfResource {
    #[default]
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
}

/// Display mode for the CPU graph in the Performance view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CpuChartView {
    #[default]
    Overall,
    PerCore,
}

/// Active right-click context menu over a process row.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub pid: u32,
    pub process_name: String,
    pub exe_path: Option<PathBuf>,
    pub status: ProcessStatus,
    pub current_priority: Option<ProcessPriority>,
    pub position: Point<Pixels>,
    pub show_priority_list: bool,
}

/// Interactive CPU affinity editor dialog state.
#[derive(Debug, Clone)]
pub struct AffinityModalState {
    pub pid: u32,
    pub process_name: String,
    pub system_mask: usize,
    pub selected_mask: usize,
}

/// Transient feedback toast rendered in the bottom-right corner.
#[derive(Debug, Clone)]
pub struct StatusBanner {
    pub message: SharedString,
    pub is_error: bool,
    pub expires_at: Instant,
}

/// Preset update speed choices matching Windows Task Manager.
pub const UPDATE_SPEEDS_MS: [(u64, &str); 3] = [(500, "0.5s"), (1000, "1.0s"), (2000, "2.0s")];

/// Root GPUI view entity for `rustmgr`.
pub struct RustMgrApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) poller: TelemetryPoller,
    pub(crate) _single_instance: Option<SingleInstanceGuard>,
    pub(crate) snapshot: Arc<SystemSnapshot>,
    pub(crate) prefs: AppPreferences,
    pub(crate) palette: ThemePalette,
    pub(crate) active_tab: ActiveTab,
    pub(crate) perf_resource: PerfResource,
    pub(crate) cpu_chart_view: CpuChartView,
    pub(crate) view_mode: ProcessViewMode,
    pub(crate) sort_column: UiSortColumn,
    pub(crate) sort_direction: SortDirection,
    pub(crate) search_input: Entity<SearchInput>,
    pub(crate) search_query: SharedString,
    pub(crate) searcher: ProcessSearcher,
    pub(crate) expanded_groups: FxHashSet<String>,
    pub(crate) collapsed_tree_nodes: FxHashSet<ProcessKey>,
    pub(crate) projected: ProjectedProcessList,
    pub(crate) projected_dirty: bool,
    pub(crate) selected_process: Option<ProcessKey>,
    pub(crate) scroll_handle: UniformListScrollHandle,
    pub(crate) scrollbar_drag_y: Option<Pixels>,
    pub(crate) icon_cache: IconCache,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) affinity_modal: Option<AffinityModalState>,
    pub(crate) banner: Option<StatusBanner>,
    pub(crate) is_paused: bool,
    pub(crate) show_details_strip: bool,
    pub(crate) _subscriptions: Vec<Subscription>,
}

impl RustMgrApp {
    /// Initializes the live `TelemetryPoller`, theme, search input, and IPC activation hook.
    pub fn new(
        prefs: AppPreferences,
        initial_tab: ActiveTab,
        single_instance: Option<SingleInstanceGuard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = ThemePalette::for_theme(prefs.theme);
        window.set_background_appearance(palette.window_background);

        let (wake_tx, wake_rx) = flume::bounded::<()>(1);
        let poller = TelemetryPoller::start_live(PollerConfig {
            interval: Duration::from_millis(prefs.poll_interval_ms.clamp(250, 5000)),
            start_paused: false,
            on_snapshot: Some(Arc::new(move || {
                let _ = wake_tx.try_send(());
            })),
        })
        .expect("failed to start live TelemetryPoller");

        let initial_snapshot = poller.snapshot();

        // Event-driven wakeup task: updates UI immediately whenever background poller publishes.
        cx.spawn(async move |this, cx| {
            while wake_rx.recv_async().await.is_ok() {
                let updated = this.update(cx, |app, cx| {
                    app.snapshot = app.poller.snapshot();
                    app.projected_dirty = true;
                    if let Some(banner) = &app.banner
                        && Instant::now() >= banner.expires_at
                    {
                        app.banner = None;
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Bridge single-instance Named Pipe IPC commands so launching a second `rustmgr.exe`
        // immediately brings this window to the foreground.
        if let Some(guard) = &single_instance {
            let ipc_rx = guard.commands().clone();
            let (ipc_async_tx, ipc_async_rx) = flume::unbounded::<IpcCommand>();
            std::thread::Builder::new()
                .name("rustmgr-ipc-bridge".to_string())
                .spawn(move || {
                    while let Ok(cmd) = ipc_rx.recv() {
                        if ipc_async_tx.send(cmd).is_err() {
                            break;
                        }
                    }
                })
                .ok();

            let window_handle = window.window_handle();
            cx.spawn(async move |this, cx| {
                while let Ok(cmd) = ipc_async_rx.recv_async().await {
                    let res = cx.update_window(window_handle, |_, window, cx| {
                        window.activate_window();
                        cx.activate(true);
                        if let IpcCommand::Activate { args } = &cmd {
                            let _ = this.update(cx, |app, cx| {
                                if args.iter().any(|a| a.contains("performance")) {
                                    app.active_tab = ActiveTab::Performance;
                                }
                                cx.notify();
                            });
                        }
                    });
                    if res.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        let search_palette = palette.clone();
        let search_input = cx.new(|cx| {
            SearchInput::new("Search name, PID, description, path…", search_palette, cx)
        });

        let search_sub = cx.subscribe(&search_input, |this, _input, event: &SearchChanged, cx| {
            this.search_query = event.0.clone();
            this.projected_dirty = true;
            this.scroll_handle.scroll_to_item(0, gpui::ScrollStrategy::Top);
            cx.notify();
        });

        Self {
            focus_handle: cx.focus_handle(),
            poller,
            _single_instance: single_instance,
            snapshot: initial_snapshot,
            prefs,
            palette,
            active_tab: initial_tab,
            perf_resource: PerfResource::Cpu,
            cpu_chart_view: CpuChartView::Overall,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_input,
            search_query: SharedString::default(),
            searcher: ProcessSearcher::new(),
            expanded_groups: FxHashSet::default(),
            collapsed_tree_nodes: FxHashSet::default(),
            projected: ProjectedProcessList::default(),
            projected_dirty: true,
            selected_process: None,
            scroll_handle: UniformListScrollHandle::new(),
            scrollbar_drag_y: None,
            icon_cache: IconCache::new(),
            context_menu: None,
            affinity_modal: None,
            banner: None,
            is_paused: false,
            show_details_strip: true,
            _subscriptions: vec![search_sub],
        }
    }

    /// Recomputes cached process rows only when underlying data, sorting, search, or expansion changed.
    pub(crate) fn ensure_projected(&mut self) {
        if !self.projected_dirty {
            return;
        }
        self.projected = project_process_rows(
            ProcessProjectionInput {
                processes: &self.snapshot.processes,
                per_process_gpu: &self.snapshot.gpu.per_process_gpu_percent,
                view_mode: self.view_mode,
                sort_column: self.sort_column,
                sort_direction: self.sort_direction,
                search_query: self.search_query.as_ref(),
                expanded_groups: &self.expanded_groups,
                collapsed_tree_nodes: &self.collapsed_tree_nodes,
            },
            &mut self.searcher,
        );
        self.projected_dirty = false;
    }

    /// Looks up the currently selected [`ProcessInfo`] in the active snapshot.
    #[must_use]
    pub(crate) fn selected_process_info(&self) -> Option<&ProcessInfo> {
        let key = self.selected_process?;
        self.snapshot.processes.iter().find(|p| p.key() == key)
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

    pub(crate) fn toggle_color_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.theme.mode = self.prefs.theme.mode.toggle();
        self.apply_theme(window, cx);
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = ThemePalette::for_theme(self.prefs.theme);
        window.set_background_appearance(self.palette.window_background);
        let next_palette = self.palette.clone();
        self.search_input
            .update(cx, |input, cx| input.set_palette(next_palette, cx));
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.is_paused = !self.is_paused;
        self.poller.set_paused(self.is_paused);
        cx.notify();
    }

    pub(crate) fn cycle_update_speed(&mut self, cx: &mut Context<Self>) {
        let current = self.prefs.poll_interval_ms;
        let next = match current {
            0..=600 => 1000,
            601..=1500 => 2000,
            _ => 500,
        };
        self.prefs.poll_interval_ms = next;
        self.poller.set_interval(Duration::from_millis(next));
        self.prefs.save();
        self.show_toast(
            format!("Update interval set to {:.1}s", next as f64 / 1000.0),
            false,
            cx,
        );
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
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn set_view_mode(&mut self, mode: ProcessViewMode, cx: &mut Context<Self>) {
        let cleared_search = !self.search_query.is_empty();
        if cleared_search {
            self.search_input.update(cx, |input, cx| input.clear(cx));
        }
        if self.view_mode != mode || cleared_search {
            self.view_mode = mode;
            self.projected_dirty = true;
            self.scroll_handle.scroll_to_item(0, gpui::ScrollStrategy::Top);
            cx.notify();
        }
    }

    pub(crate) fn toggle_group_expanded(&mut self, group_key: String, cx: &mut Context<Self>) {
        if !self.expanded_groups.remove(&group_key) {
            self.expanded_groups.insert(group_key);
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_tree_node(&mut self, key: ProcessKey, cx: &mut Context<Self>) {
        if !self.collapsed_tree_nodes.remove(&key) {
            self.collapsed_tree_nodes.insert(key);
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn open_context_menu(
        &mut self,
        proc: &ProcessInfo,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pid = proc.pid;
        self.selected_process = Some(proc.key());
        self.context_menu = Some(ContextMenuState {
            pid,
            process_name: proc.name.clone(),
            exe_path: proc
                .metadata
                .as_deref()
                .and_then(|m| m.exe_path.clone()),
            status: proc.status,
            current_priority: None,
            position,
            show_priority_list: false,
        });
        cx.notify();

        // Query live Win32 priority class off the UI thread.
        cx.spawn(async move |this, cx| {
            let prio = cx
                .background_executor()
                .spawn(async move { get_priority(pid).ok() })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(menu) = &mut app.context_menu
                    && menu.pid == pid
                {
                    menu.current_priority = prio;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn show_toast(
        &mut self,
        message: impl Into<SharedString>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let expires_at = Instant::now() + Duration::from_secs(4);
        self.banner = Some(StatusBanner {
            message: message.into(),
            is_error,
            expires_at,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            gpui::Timer::after(Duration::from_millis(4100)).await;
            let _ = this.update(cx, |app, cx| {
                if let Some(b) = &app.banner
                    && Instant::now() >= b.expires_at
                {
                    app.banner = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Runs a blocking Win32 process control call on the background executor and reports the result.
    pub(crate) fn run_process_action<F>(
        &mut self,
        label: String,
        action: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        self.context_menu = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = cx.background_executor().spawn(async move { action() }).await;
            let _ = this.update(cx, |app, cx| match outcome {
                Ok(ok_msg) => {
                    app.poller.refresh_now();
                    app.show_toast(ok_msg, false, cx);
                }
                Err(err_msg) => {
                    app.show_toast(format!("{label}: {err_msg}"), true, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn action_kill(&mut self, pid: u32, name: String, cx: &mut Context<Self>) {
        self.run_process_action(
            format!("End {name}"),
            move || {
                kill_process(pid)
                    .map(|()| format!("Terminated {name} (PID {pid})"))
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn action_kill_tree(&mut self, pid: u32, name: String, cx: &mut Context<Self>) {
        self.run_process_action(
            format!("End tree {name}"),
            move || {
                kill_process_tree(pid)
                    .map(|report| {
                        if report.failed.is_empty() {
                            format!(
                                "Terminated {} process(es) in {name} tree",
                                report.terminated.len()
                            )
                        } else {
                            format!(
                                "Terminated {}, {} denied in {name} tree",
                                report.terminated.len(),
                                report.failed.len()
                            )
                        }
                    })
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn action_toggle_suspend(
        &mut self,
        pid: u32,
        name: String,
        is_suspended: bool,
        cx: &mut Context<Self>,
    ) {
        if is_suspended {
            self.run_process_action(
                format!("Resume {name}"),
                move || {
                    resume_process(pid)
                        .map(|()| format!("Resumed {name} (PID {pid})"))
                        .map_err(|e| e.to_string())
                },
                cx,
            );
        } else {
            self.run_process_action(
                format!("Suspend {name}"),
                move || {
                    suspend_process(pid)
                        .map(|()| format!("Suspended {name} (PID {pid})"))
                        .map_err(|e| e.to_string())
                },
                cx,
            );
        }
    }

    pub(crate) fn action_toggle_eco(
        &mut self,
        pid: u32,
        name: String,
        currently_eco: bool,
        cx: &mut Context<Self>,
    ) {
        let target = !currently_eco;
        self.run_process_action(
            format!("Efficiency mode ({name})"),
            move || {
                set_efficiency_mode(pid, target)
                    .map(|()| {
                        if target {
                            format!("Enabled Efficiency Mode for {name} (PID {pid})")
                        } else {
                            format!("Disabled Efficiency Mode for {name} (PID {pid})")
                        }
                    })
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn action_set_priority(
        &mut self,
        pid: u32,
        name: String,
        priority: ProcessPriority,
        cx: &mut Context<Self>,
    ) {
        let lbl = priority_label(priority);
        self.run_process_action(
            format!("Set priority ({name})"),
            move || {
                set_priority(pid, priority)
                    .map(|()| format!("Set {name} (PID {pid}) priority to {lbl}"))
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn action_open_location(
        &mut self,
        path: Option<PathBuf>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = path else {
            self.show_toast(format!("Executable path unavailable for {name}"), true, cx);
            return;
        };
        self.run_process_action(
            format!("Open location ({name})"),
            move || {
                open_file_location(&path)
                    .map(|()| format!("Opened Explorer at {}", path.display()))
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    pub(crate) fn open_affinity_modal(
        &mut self,
        pid: u32,
        process_name: String,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { get_affinity(pid) })
                .await;
            let _ = this.update(cx, |app, cx| match res {
                Ok(aff) => {
                    app.affinity_modal = Some(AffinityModalState {
                        pid,
                        process_name,
                        system_mask: aff.system_mask,
                        selected_mask: aff.process_mask,
                    });
                    cx.notify();
                }
                Err(e) => {
                    app.show_toast(format!("Cannot read affinity for {process_name}: {e}"), true, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn apply_affinity_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.affinity_modal.take() else {
            return;
        };
        let pid = modal.pid;
        let name = modal.process_name;
        let mask = modal.selected_mask;
        self.run_process_action(
            format!("Set affinity ({name})"),
            move || {
                set_affinity(pid, mask)
                    .map(|()| {
                        format!(
                            "Updated CPU affinity for {name} (PID {pid}) — {} core(s)",
                            mask.count_ones()
                        )
                    })
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    // --- Keyboard Action Handlers ---

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = ActiveTab::Processes;
        let handle = self.search_input.read(cx).focus_handle(cx);
        window.focus(&handle);
        cx.notify();
    }

    fn on_dismiss_or_clear(
        &mut self,
        _: &DismissOrClear,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.affinity_modal.is_some() {
            self.affinity_modal = None;
            cx.notify();
            return;
        }
        if self.context_menu.is_some() {
            self.context_menu = None;
            cx.notify();
            return;
        }
        if !self.search_query.is_empty() {
            self.search_input.update(cx, |input, cx| input.clear(cx));
            return;
        }
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn on_refresh_now(&mut self, _: &RefreshNow, _: &mut Window, cx: &mut Context<Self>) {
        self.poller.refresh_now();
        self.show_toast("Refreshed telemetry snapshot", false, cx);
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_pause(cx);
    }

    fn on_kill_selected(
        &mut self,
        _: &KillSelectedProcess,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only terminate via Delete when actively viewing the Processes list with no overlays
        // and not typing inside the search bar.
        if self.active_tab != ActiveTab::Processes
            || self.affinity_modal.is_some()
            || self.context_menu.is_some()
            || self.search_input.read(cx).focus_handle(cx).is_focused(window)
        {
            return;
        }
        if let Some(proc) = self.selected_process_info().cloned() {
            self.action_kill(proc.pid, proc.name, cx);
        }
    }

    fn on_tab_processes(&mut self, _: &TabProcesses, _: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = ActiveTab::Processes;
        cx.notify();
    }

    fn on_tab_performance(&mut self, _: &TabPerformance, _: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = ActiveTab::Performance;
        cx.notify();
    }

    fn on_cycle_theme(&mut self, _: &CycleThemeStyle, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.prefs.theme.style {
            ThemeStyle::LiquidGlass => ThemeStyle::Antigravity,
            ThemeStyle::Antigravity => ThemeStyle::TaskManager,
            ThemeStyle::TaskManager => ThemeStyle::LiquidGlass,
        };
        self.set_theme_style(next, window, cx);
    }

    fn on_toggle_mode(&mut self, _: &ToggleColorMode, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_color_mode(window, cx);
    }

    /// Renders the left navigation rail (Processes / Performance + live mini gauges).
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let cpu_pct = format_percent_int(self.snapshot.cpu.total_percent);
        let mem_pct = format_percent_int(self.snapshot.memory.usage_percent);
        let gpu_pct = format_percent_int(self.snapshot.gpu.overall_percent);
        let proc_count = self.snapshot.processes.len();

        let nav_item = |id: &'static str,
                        tab: ActiveTab,
                        icon: &'static str,
                        label: &'static str,
                        badge: String| {
            let active = self.active_tab == tab;
            let p_ref = p;
            div()
                .id(id)
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(36.0))
                .px_3()
                .rounded(p_ref.radius_control)
                .cursor_pointer()
                .bg(if active {
                    p_ref.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if active {
                    p_ref.accent_border
                } else {
                    gpui::transparent_black()
                })
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.bg(p_ref.row_hover_bg)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    this.context_menu = None;
                    cx.notify();
                }))
                .when(active && p_ref.use_left_nav_pill, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(2.0))
                            .top(px(8.0))
                            .bottom(px(8.0))
                            .w(px(3.0))
                            .rounded_full()
                            .bg(p_ref.accent),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(if active {
                                    p_ref.accent
                                } else {
                                    p_ref.text_secondary
                                })
                                .child(icon),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(if active {
                                    p_ref.text_primary
                                } else {
                                    p_ref.text_secondary
                                })
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(p_ref.radius_badge)
                        .bg(if active {
                            p_ref.accent.alpha(0.22)
                        } else {
                            p_ref.elevated_bg
                        })
                        .font_family(p_ref.font_mono)
                        .text_size(px(10.5))
                        .text_color(if active {
                            p_ref.accent
                        } else {
                            p_ref.text_muted
                        })
                        .child(badge),
                )
        };

        let mini_meter = |label: &'static str, value_str: String, pct: f32, color: gpui::Hsla| {
            let fill_frac = (pct.clamp(0.0, 100.0) / 100.0).max(0.01);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .text_size(px(11.0))
                        .child(div().text_color(p.text_muted).child(label))
                        .child(
                            div()
                                .font_family(p.font_mono)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(value_str),
                        ),
                )
                .child(
                    div()
                        .h(px(4.0))
                        .w_full()
                        .rounded_full()
                        .bg(p.divider)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(fill_frac))
                                .rounded_full()
                                .bg(color),
                        ),
                )
        };

        div()
            .flex()
            .flex_col()
            .justify_between()
            .w(px(196.0))
            .flex_shrink_0()
            .h_full()
            .p_2p5()
            .bg(p.sidebar_bg)
            .border_r_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .px_2p5()
                            .pb_1()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text_muted)
                            .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                            .child("WORKSPACE"),
                    )
                    .child(nav_item(
                        "nav-processes",
                        ActiveTab::Processes,
                        "≡",
                        "Processes",
                        proc_count.to_string(),
                    ))
                    .child(nav_item(
                        "nav-performance",
                        ActiveTab::Performance,
                        "∿",
                        "Performance",
                        cpu_pct.clone(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .p_3()
                    .rounded(p.radius_card)
                    .bg(p.card_surface())
                    .border_1()
                    .border_color(p.border_specular)
                    .shadow(p.card_shadow.clone())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text_muted)
                            .when(p.use_mono_headers, |el| el.font_family(p.font_mono))
                            .child("LIVE VITALS")
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(if self.is_paused { p.warning } else { p.success }),
                            ),
                    )
                    .child(mini_meter(
                        "CPU",
                        cpu_pct,
                        self.snapshot.cpu.total_percent,
                        p.chart_cpu,
                    ))
                    .child(mini_meter(
                        "Memory",
                        mem_pct,
                        self.snapshot.memory.usage_percent,
                        p.chart_memory,
                    ))
                    .child(mini_meter(
                        "GPU",
                        gpu_pct,
                        self.snapshot.gpu.overall_percent,
                        p.chart_gpu,
                    ))
                    .child(
                        div()
                            .pt_1p5()
                            .border_t_1()
                            .border_color(p.divider)
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_size(px(10.5))
                            .text_color(p.text_muted)
                            .child(format!("{} style", self.prefs.theme.style.short_label()))
                            .child(self.prefs.theme.mode.label()),
                    ),
            )
    }

    /// Renders the thin bottom statusbar with snapshot profiling & counts.
    fn render_statusbar(&self) -> impl IntoElement {
        let p = &self.palette;
        let snap = &self.snapshot;
        let poll_ms = snap.collection_duration.as_secs_f64() * 1000.0;
        let status_dot = if self.is_paused { p.warning } else { p.success };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(26.0))
            .px_3()
            .bg(p.titlebar_bg)
            .border_t_1()
            .border_color(p.border_subtle)
            .text_size(px(11.0))
            .text_color(p.text_muted)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(6.5)).rounded_full().bg(status_dot))
                            .child(if self.is_paused {
                                "Paused (Ctrl+P to resume)"
                            } else {
                                "Live NTAPI telemetry"
                            }),
                    )
                    .child(
                        div()
                            .font_family(p.font_mono)
                            .child(format!("Processes: {}", format_count(snap.processes.len() as u64))),
                    )
                    .child(
                        div()
                            .font_family(p.font_mono)
                            .child(format!("Threads: {}", format_count(snap.cpu.thread_count as u64))),
                    )
                    .child(
                        div()
                            .font_family(p.font_mono)
                            .child(format!("Handles: {}", format_count(snap.cpu.handle_count as u64))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .font_family(p.font_mono)
                    .child(format!("Tick #{}", snap.sequence))
                    .child(format!("Poll: {poll_ms:.1} ms"))
                    .child(format!(
                        "{} · {}",
                        self.prefs.theme.style.short_label(),
                        self.prefs.theme.mode.label()
                    )),
            )
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let banner = self.banner.as_ref()?;
        let p = &self.palette;
        let accent = if banner.is_error { p.danger } else { p.success };
        let bg = if banner.is_error {
            p.danger_soft
        } else {
            p.success_soft
        };

        Some(
            div()
                .id("toast-banner")
                .occlude()
                .absolute()
                .right_4()
                .bottom(px(36.0))
                .max_w(px(460.0))
                .px_3()
                .py_2()
                .rounded(p.radius_control)
                .bg(p.menu_bg)
                .border_1()
                .border_color(accent.alpha(0.65))
                .shadow(p.menu_shadow.clone())
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.banner = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .mt(px(1.0))
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(p.radius_badge)
                                .bg(bg)
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(accent)
                                .child(if banner.is_error { "ERROR" } else { "OK" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(p.text_primary)
                                .child(banner.message.clone()),
                        ),
                ),
        )
    }
}

impl Focusable for RustMgrApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RustMgrApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_projected();
        let p = self.palette.clone();

        let main_content = match self.active_tab {
            ActiveTab::Processes => views::processes::render_processes_view(self, window, cx).into_any_element(),
            ActiveTab::Performance => views::performance::render_performance_view(self, cx).into_any_element(),
        };

        let context_overlay = views::processes::render_context_menu(self, window, cx);
        let affinity_overlay = views::processes::render_affinity_modal(self, cx);
        let toast_overlay = self.render_banner(cx);

        div()
            .id("rustmgr-root")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(p.canvas_bg)
            .text_color(p.text_primary)
            .font_family(p.font_ui)
            .key_context("RustMgr")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_dismiss_or_clear))
            .on_action(cx.listener(Self::on_refresh_now))
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_kill_selected))
            .on_action(cx.listener(Self::on_tab_processes))
            .on_action(cx.listener(Self::on_tab_performance))
            .on_action(cx.listener(Self::on_cycle_theme))
            .on_action(cx.listener(Self::on_toggle_mode))
            .child(views::titlebar::render_titlebar(self, window, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(main_content),
                    ),
            )
            .child(self.render_statusbar())
            .children(context_overlay)
            .children(affinity_overlay)
            .children(toast_overlay)
    }
}
