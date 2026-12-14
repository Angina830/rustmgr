//! Root GPUI application view wiring `sys-core` telemetry, process/service/startup
//! management, single-instance activation IPC, `gpui-component` theming/dialogs/notifications,
//! continuous smooth chart scrolling, motion animations (sidebar, inspector, group expand,
//! smooth wheel scrolling, tab transitions), resizable columns, and native Windows caption controls.

mod animation;
mod extra_actions;
mod inspector_ctrl;
mod keyboard;
mod launch;
mod prefs_ctrl;
mod process_actions;
mod render;
mod system_integration;
#[cfg(test)]
mod tests;
mod tray;
mod types;

pub(crate) use animation::ScrollTarget;
pub use animation::UPDATE_SPEEDS_MS;
#[allow(unused_imports)]
pub(crate) use animation::{
    EXIT_FLASH_DURATION, FLASH_ANIM_INTERVAL, MAX_EXITING_FLASHES, MOTION_DURATION_MS,
    PERF_CHART_FRAME_INTERVAL, PERF_ECO_FRAME_INTERVAL, PERF_PER_CORE_FRAME_INTERVAL,
    SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_EXPANDED_WIDTH, SPAWN_FLASH_DURATION, ScalarAnim,
    SmoothScrollState, compute_smooth_wheel_target, perf_chart_frame_interval,
    perf_chart_should_animate,
};
pub(crate) use keyboard::should_ctrl_freeze;
pub(crate) use launch::HelperServiceOp;
pub use launch::{
    ActiveTab, DISABLE_IFEO_ARG, ENABLE_IFEO_ARG, FORCE_ARG, HeadlessCommand, INSTALL_SERVICE_ARG,
    LaunchOptions, NO_SHIFT_BYPASS_ARG, START_SERVICE_ARG, STOP_SERVICE_ARG, UNINSTALL_SERVICE_ARG,
    build_elevation_relaunch_args, window_title_for_elevation,
};
#[allow(unused_imports)]
pub(crate) use render::footer_shows_uptime;
pub(crate) use system_integration::{
    is_service_transport_error, query_system_integration_snapshot, retry_via_service,
};
#[allow(unused_imports)]
pub(crate) use tray::tray_menu_labels;
pub use types::{
    AffinityEditorState, AppHistorySort, CpuChartView, DetailsSort, ExportScope,
    FileLockFinderState, HandleTypeFilter, InspectorState, InspectorTab, LoadState,
    MemoryRegionFilter, PerfResource, ResizableColumn, RunTaskDialogState, ServiceFilter,
    SettingsCategory, ToggleableColumn,
};
pub(crate) use types::{
    IntegrationActionOutcome, PerfChartCache, SystemIntegrationSnapshot, can_dump_process,
    effective_group_by_type_for_sort,
};

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, Entity, FocusHandle, KeyBinding, ScrollHandle, SharedString, Subscription,
    UniformListScrollHandle, Window, actions, prelude::*,
};
use gpui_component::input::{InputEvent, InputState};
use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::ifeo::IfeoStatus;
use sys_core::poller::{PollerConfig, TelemetryPoller};
use sys_core::process::metadata::set_icon_ready_callback;
use sys_core::process::{
    ProcessInfo, ProcessKey, ProcessPriority, ProcessSearcher, ProcessSortColumn, SortDirection,
    set_current_process_windows_topmost,
};
use sys_core::service_ipc::ServiceInfo as HelperServiceInfo;
use sys_core::services::ServiceInfo;
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard};
use sys_core::snapshot::SystemSnapshot;
use sys_core::startup::{StartupEntry, StartupSource};
use sys_core::win32::privilege::{
    hide_current_process_main_window, is_current_process_main_window_iconic,
    restore_current_process_main_window,
};
use sys_core::win32::tray::TrayController;

use crate::i18n::tr;
use crate::icons::IconCache;
use crate::process_model::{
    PinnedTarget, ProcessQuickFilter, ProcessViewMode, ProjectedProcessList, UiSortColumn,
};
use crate::theme::{AppPreferences, ThemePalette};

actions!(
    rustmgr,
    [
        FocusSearch,
        DismissOrClear,
        RefreshNow,
        TogglePause,
        KillSelectedProcess,
        KillProcessTreeSelected,
        CopySelection,
        ExportCurrentTable,
        ShowShortcutsHelp,
        NavUp,
        NavDown,
        NavPageUp,
        NavPageDown,
        NavHome,
        NavEnd,
        NavCollapse,
        NavExpand,
        NavActivate,
        TabProcesses,
        TabPerformance,
        TabAppHistory,
        TabStartup,
        TabUsers,
        TabDetails,
        TabServices,
        TabSettings,
        ToggleSidebar,
        ToggleSplitView,
        CycleThemeStyle,
        ToggleColorMode,
        RunNewTaskAction,
        OpenFileLockFinder,
        ToggleAlwaysOnTop,
        OpenNativeTaskMgr,
        RestartAsAdmin,
    ]
);

/// Registers all global application keybindings.
pub fn bind_app_keys(cx: &mut App) {
    let ctx = Some("RustMgr");
    cx.bind_keys([
        KeyBinding::new("ctrl-f", FocusSearch, ctx),
        KeyBinding::new("escape", DismissOrClear, ctx),
        KeyBinding::new("f5", RefreshNow, ctx),
        KeyBinding::new("ctrl-p", TogglePause, ctx),
        KeyBinding::new("delete", KillSelectedProcess, ctx),
        KeyBinding::new("shift-delete", KillProcessTreeSelected, ctx),
        KeyBinding::new("ctrl-c", CopySelection, ctx),
        KeyBinding::new("ctrl-e", ExportCurrentTable, ctx),
        KeyBinding::new("f1", ShowShortcutsHelp, ctx),
        KeyBinding::new("shift-/", ShowShortcutsHelp, ctx),
        KeyBinding::new("up", NavUp, ctx),
        KeyBinding::new("down", NavDown, ctx),
        KeyBinding::new("pageup", NavPageUp, ctx),
        KeyBinding::new("pagedown", NavPageDown, ctx),
        KeyBinding::new("home", NavHome, ctx),
        KeyBinding::new("end", NavEnd, ctx),
        KeyBinding::new("left", NavCollapse, ctx),
        KeyBinding::new("right", NavExpand, ctx),
        KeyBinding::new("enter", NavActivate, ctx),
        KeyBinding::new("ctrl-1", TabProcesses, ctx),
        KeyBinding::new("ctrl-2", TabPerformance, ctx),
        KeyBinding::new("ctrl-3", TabAppHistory, ctx),
        KeyBinding::new("ctrl-4", TabStartup, ctx),
        KeyBinding::new("ctrl-5", TabUsers, ctx),
        KeyBinding::new("ctrl-6", TabDetails, ctx),
        KeyBinding::new("ctrl-7", TabServices, ctx),
        KeyBinding::new("ctrl-,", TabSettings, ctx),
        KeyBinding::new("ctrl-b", ToggleSidebar, ctx),
        KeyBinding::new("ctrl-\\", ToggleSplitView, ctx),
        KeyBinding::new("ctrl-shift-t", CycleThemeStyle, ctx),
        KeyBinding::new("ctrl-shift-d", ToggleColorMode, ctx),
        KeyBinding::new("ctrl-n", RunNewTaskAction, ctx),
        KeyBinding::new("ctrl-shift-l", OpenFileLockFinder, ctx),
        KeyBinding::new("ctrl-t", ToggleAlwaysOnTop, ctx),
        KeyBinding::new("ctrl-shift-m", OpenNativeTaskMgr, ctx),
        KeyBinding::new("ctrl-shift-u", RestartAsAdmin, ctx),
    ]);
}

/// Root GPUI view entity for `rustmgr`.
pub struct RustMgrApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) poller: TelemetryPoller,
    pub(crate) single_instance: Option<SingleInstanceGuard>,
    pub(crate) is_elevated: bool,
    pub(crate) allow_multiple: bool,
    pub(crate) elevation_in_progress: bool,

    // Phase 4: System Integration (IFEO + optional rustmgr-svc helper service)
    pub(crate) ifeo_status: Option<IfeoStatus>,
    pub(crate) helper_service_info: Option<HelperServiceInfo>,
    pub(crate) service_connected: bool,
    pub(crate) system_integration_busy: bool,
    system_integration_gen: u64,

    pub(crate) snapshot: Arc<SystemSnapshot>,
    pub(crate) last_tick_at: Instant,
    pub(crate) tick_interval_ms: f32,
    chart_scroll_head: f64,
    chart_last_frame_at: Instant,
    last_eco_chart_sync: Instant,
    last_window_active: bool,
    pub(crate) last_viewport_width: f32,
    perf_chart_frame_scheduled: bool,
    flash_anim_frame_scheduled: bool,
    pub(crate) perf_chart_cache: PerfChartCache,
    pub(crate) prefs: AppPreferences,
    pub(crate) palette: ThemePalette,
    pub(crate) active_tab: ActiveTab,
    pub(crate) perf_resource: PerfResource,
    pub(crate) cpu_chart_view: CpuChartView,
    pub(crate) view_mode: ProcessViewMode,
    pub(crate) sort_column: UiSortColumn,
    pub(crate) sort_direction: SortDirection,
    group_by_type_override: Option<bool>,
    pub(crate) quick_filter: ProcessQuickFilter,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) search_query: SharedString,
    pub(crate) searcher: ProcessSearcher,
    pub(crate) port_search_cache: Option<(u16, FxHashSet<u32>)>,
    port_search_gen: u64,
    pub(crate) inspector: InspectorState,
    pub(crate) expanded_groups: FxHashSet<String>,
    group_anims: FxHashMap<String, ScalarAnim>,
    pub(crate) collapsed_tree_nodes: FxHashSet<ProcessKey>,
    known_process_keys: FxHashSet<ProcessKey>,
    spawn_flashes: FxHashMap<ProcessKey, Instant>,
    exiting_flashes: Vec<(ProcessInfo, Instant)>,
    pub(crate) projected: ProjectedProcessList,
    pub(crate) projected_dirty: bool,
    pub(crate) selected_process: Option<ProcessKey>,
    pub(crate) selected_group_key: Option<String>,
    pub(crate) selected_priority: Option<(u32, ProcessPriority)>,
    pinned_anchor: Option<(PinnedTarget, usize)>,
    pub(crate) closing_inspector_snapshot: Option<ProcessInfo>,
    sidebar_width_anim: ScalarAnim,
    inspector_anim: ScalarAnim,
    smooth_scrolls: [SmoothScrollState; ScrollTarget::COUNT],
    pub(crate) resizing_column: Option<(ResizableColumn, f32, f32)>,
    pub(crate) resizing_split_pane: Option<(f32, f32)>,
    pub(crate) split_view_restore_width: Option<f32>,
    pub(crate) scroll_handle: UniformListScrollHandle,
    pub(crate) less_details_scroll_handle: ScrollHandle,
    pub(crate) table_hscroll_handle: ScrollHandle,
    pub(crate) perf_rail_scroll_handle: ScrollHandle,
    pub(crate) perf_detail_scroll_handle: ScrollHandle,
    pub(crate) settings_scroll_handle: ScrollHandle,
    pub(crate) inspector_scroll_handle: ScrollHandle,
    pub(crate) inspector_list_scroll_handle: UniformListScrollHandle,
    pub(crate) icon_cache: IconCache,
    pub(crate) is_paused: bool,
    pub(crate) ctrl_freeze_active: bool,
    pending_snapshot_during_ctrl: Option<Arc<SystemSnapshot>>,
    tray: Option<TrayController>,
    tray_bridge_gen: u64,

    // Extra sidebar tabs & Settings state
    pub(crate) settings_category: SettingsCategory,
    pub(crate) extra_search_input: Entity<InputState>,
    pub(crate) extra_search_query: SharedString,
    extra_search_clear_pending: bool,
    pub(crate) app_history_sort: (AppHistorySort, SortDirection),
    pub(crate) app_history_scroll_handle: UniformListScrollHandle,
    pub(crate) startup_entries: Option<Vec<StartupEntry>>,
    pub(crate) selected_startup_key: Option<(StartupSource, String)>,
    pub(crate) startup_scroll_handle: UniformListScrollHandle,
    pub(crate) expanded_users: FxHashSet<String>,
    pub(crate) users_scroll_handle: UniformListScrollHandle,
    pub(crate) details_sort: (DetailsSort, SortDirection),
    pub(crate) details_scroll_handle: UniformListScrollHandle,
    pub(crate) services_list: Option<Vec<ServiceInfo>>,
    pub(crate) services_filter: ServiceFilter,
    pub(crate) selected_service_name: Option<String>,
    pub(crate) services_scroll_handle: UniformListScrollHandle,

    run_task_sub: Option<Subscription>,
    file_lock_sub: Option<Subscription>,
    active_file_lock_state: Option<Entity<FileLockFinderState>>,
    pub(crate) _subscriptions: Vec<Subscription>,
}

/// Background telemetry poller and system-integration probe started before `Application::new()`
/// so process/CPU/memory collection runs concurrently with DirectX/DirectWrite initialization.
pub(crate) struct EarlyStartupHandles {
    pub(crate) poller: TelemetryPoller,
    pub(crate) wake_rx: flume::Receiver<()>,
    pub(crate) integration_rx: Option<flume::Receiver<SystemIntegrationSnapshot>>,
}

impl EarlyStartupHandles {
    /// Launches background telemetry collection and IFEO/service status probing in `< 1 ms`.
    pub(crate) fn spawn(poll_interval_ms: u64) -> Self {
        let poll_ms = poll_interval_ms.clamp(250, 5000);
        let (wake_tx, wake_rx) = flume::bounded::<()>(1);
        let poller = TelemetryPoller::start_live(PollerConfig {
            interval: Duration::from_millis(poll_ms),
            warmup_interval: Some(Duration::from_millis(65)),
            start_paused: false,
            on_snapshot: Some(Arc::new(move || {
                let _ = wake_tx.try_send(());
            })),
        })
        .expect("failed to start live TelemetryPoller");

        let (int_tx, int_rx) = flume::bounded::<SystemIntegrationSnapshot>(1);
        let integration_rx = if std::thread::Builder::new()
            .name("rustmgr-sys-probe".to_string())
            .spawn(move || {
                let _ = int_tx.send(query_system_integration_snapshot());
                prewarm_ui_subsystems();
            })
            .is_ok()
        {
            Some(int_rx)
        } else {
            None
        };

        Self {
            poller,
            wake_rx,
            integration_rx,
        }
    }
}

/// Complete launch configuration and pre-spawned background handles passed into [`RustMgrApp::new`].
pub(crate) struct AppLaunchContext {
    pub(crate) prefs: AppPreferences,
    pub(crate) initial_tab: ActiveTab,
    pub(crate) single_instance: Option<SingleInstanceGuard>,
    pub(crate) is_elevated: bool,
    pub(crate) allow_multiple: bool,
    pub(crate) early: EarlyStartupHandles,
}

impl RustMgrApp {
    /// Initializes the live UI state over a pre-warmed [`AppLaunchContext`], theme, inputs,
    /// motion animators, and IPC hook.
    pub(crate) fn new(
        launch: AppLaunchContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let AppLaunchContext {
            prefs,
            initial_tab,
            single_instance,
            is_elevated,
            allow_multiple,
            early,
        } = launch;
        let palette = ThemePalette::for_theme(prefs.theme);
        palette.apply_to_gpui_theme(cx);
        window.set_background_appearance(palette.window_background);

        if prefs.always_on_top {
            let _ = set_current_process_windows_topmost(true);
        }

        let poll_ms = prefs.poll_interval_ms.clamp(250, 5000);
        let EarlyStartupHandles {
            poller,
            wake_rx,
            mut integration_rx,
        } = early;

        // Drain any wake signal emitted before reading the initial snapshot; any newer
        // snapshot published afterward re-signals `wake_rx` cleanly.
        while wake_rx.try_recv().is_ok() {}
        let initial_snapshot = poller.snapshot();

        cx.spawn(async move |this, cx| {
            while wake_rx.recv_async().await.is_ok() {
                let updated = this.update(cx, |app, cx| {
                    let snap = app.poller.snapshot();
                    if app.ctrl_freeze_active {
                        app.pending_snapshot_during_ctrl = Some(snap);
                        return;
                    }
                    app.apply_incoming_snapshot(snap, cx);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Coalesced repaint wake when lazily requested visible-row shell icons finish extracting.
        let (icon_wake_tx, icon_wake_rx) = flume::bounded::<()>(1);
        set_icon_ready_callback(Some(Arc::new(move || {
            let _ = icon_wake_tx.try_send(());
        })));
        cx.spawn(async move |this, cx| {
            while icon_wake_rx.recv_async().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    set_icon_ready_callback(None);
                    break;
                }
            }
        })
        .detach();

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
                        let _ = restore_current_process_main_window();
                        window.activate_window();
                        cx.activate(true);
                        if let IpcCommand::Activate { args } = &cmd {
                            let _ = this.update(cx, |app, cx| {
                                if let Some(target_tab) = ActiveTab::from_cli_args(args) {
                                    app.set_active_tab(target_tab, cx);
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

        let s = tr(prefs.language);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(s.search_placeholder)
                .clean_on_escape()
        });
        let extra_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(s.search_placeholder)
                .clean_on_escape()
        });

        let search_sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value();
                this.pinned_anchor = None;
                this.trigger_port_search_if_needed(cx);
                this.projected_dirty = true;
                this.reset_process_scroll_to_top();
                cx.notify();
            }
        });

        let extra_search_sub = cx.subscribe(
            &extra_search_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.extra_search_query = input.read(cx).value();
                    cx.notify();
                }
            },
        );

        let initial_sidebar_w = if prefs.sidebar_collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_EXPANDED_WIDTH
        };

        let initial_seq = initial_snapshot.sequence as f64;
        let initial_view_mode = if prefs.remember_window_geometry {
            prefs
                .last_view_mode
                .as_deref()
                .and_then(ProcessViewMode::from_slug)
                .unwrap_or(ProcessViewMode::Grouped)
        } else {
            ProcessViewMode::Grouped
        };
        let known_process_keys: FxHashSet<ProcessKey> = initial_snapshot
            .processes
            .iter()
            .filter(|p| p.pid != 0)
            .map(ProcessInfo::key)
            .collect();
        let now_init = Instant::now();
        let mut app = Self {
            focus_handle: cx.focus_handle(),
            poller,
            single_instance,
            is_elevated,
            allow_multiple,
            elevation_in_progress: false,
            ifeo_status: None,
            helper_service_info: None,
            service_connected: false,
            system_integration_busy: false,
            system_integration_gen: 0,
            snapshot: initial_snapshot,
            last_tick_at: now_init,
            tick_interval_ms: poll_ms as f32,
            chart_scroll_head: (initial_seq - 1.0).max(0.0),
            chart_last_frame_at: now_init,
            last_eco_chart_sync: now_init,
            last_window_active: true,
            last_viewport_width: 1260.0,
            perf_chart_frame_scheduled: false,
            flash_anim_frame_scheduled: false,
            perf_chart_cache: PerfChartCache::default(),
            prefs,
            palette,
            active_tab: initial_tab,
            perf_resource: PerfResource::Cpu,
            cpu_chart_view: CpuChartView::Overall,
            view_mode: initial_view_mode,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            group_by_type_override: None,
            quick_filter: ProcessQuickFilter::All,
            search_input,
            search_query: SharedString::default(),
            searcher: ProcessSearcher::new(),
            port_search_cache: None,
            port_search_gen: 0,
            inspector: InspectorState::default(),
            expanded_groups: FxHashSet::default(),
            group_anims: FxHashMap::default(),
            collapsed_tree_nodes: FxHashSet::default(),
            known_process_keys,
            spawn_flashes: FxHashMap::default(),
            exiting_flashes: Vec::new(),
            projected: ProjectedProcessList::default(),
            projected_dirty: true,
            selected_process: None,
            selected_group_key: None,
            selected_priority: None,
            pinned_anchor: None,
            closing_inspector_snapshot: None,
            sidebar_width_anim: ScalarAnim::stationary(initial_sidebar_w),
            inspector_anim: ScalarAnim::stationary(0.0),
            smooth_scrolls: std::array::from_fn(|_| SmoothScrollState::default()),
            resizing_column: None,
            resizing_split_pane: None,
            split_view_restore_width: None,
            scroll_handle: UniformListScrollHandle::new(),
            less_details_scroll_handle: ScrollHandle::new(),
            table_hscroll_handle: ScrollHandle::new(),
            perf_rail_scroll_handle: ScrollHandle::new(),
            perf_detail_scroll_handle: ScrollHandle::new(),
            settings_scroll_handle: ScrollHandle::new(),
            inspector_scroll_handle: ScrollHandle::new(),
            inspector_list_scroll_handle: UniformListScrollHandle::new(),
            icon_cache: IconCache::new(),
            is_paused: false,
            ctrl_freeze_active: false,
            pending_snapshot_during_ctrl: None,
            tray: None,
            tray_bridge_gen: 0,
            settings_category: SettingsCategory::All,
            extra_search_input,
            extra_search_query: SharedString::default(),
            extra_search_clear_pending: false,
            app_history_sort: (AppHistorySort::CpuTime, SortDirection::Descending),
            app_history_scroll_handle: UniformListScrollHandle::new(),
            startup_entries: None,
            selected_startup_key: None,
            startup_scroll_handle: UniformListScrollHandle::new(),
            expanded_users: FxHashSet::default(),
            users_scroll_handle: UniformListScrollHandle::new(),
            details_sort: (DetailsSort::Cpu, SortDirection::Descending),
            details_scroll_handle: UniformListScrollHandle::new(),
            services_list: None,
            services_filter: ServiceFilter::All,
            selected_service_name: None,
            services_scroll_handle: UniformListScrollHandle::new(),
            run_task_sub: None,
            file_lock_sub: None,
            active_file_lock_state: None,
            _subscriptions: vec![search_sub, extra_search_sub],
        };

        if initial_tab == ActiveTab::Startup {
            app.refresh_startup_entries(cx);
        } else if initial_tab == ActiveTab::Services {
            app.refresh_services_list(cx);
        }
        // Consume pre-spawned IFEO & helper-service probe if already finished during GPU init,
        // or await completion off the UI thread.
        match integration_rx.take() {
            Some(rx) => match rx.try_recv() {
                Ok(snap) => {
                    app.apply_system_integration_snapshot(snap, cx);
                }
                Err(_) => {
                    let req_gen = app.system_integration_gen;
                    cx.spawn(async move |this, cx| {
                        let Ok(snap) = rx.recv_async().await else {
                            return;
                        };
                        let _ = this.update(cx, |app, cx| {
                            if app.system_integration_gen != req_gen {
                                return;
                            }
                            app.apply_system_integration_snapshot(snap, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                }
            },
            None => app.refresh_system_integration_status(cx),
        }

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if !active {
                this.clear_ctrl_freeze(cx);
                if this.prefs.minimize_to_tray && this.tray.is_some() {
                    if is_current_process_main_window_iconic() {
                        let _ = hide_current_process_main_window();
                    } else {
                        let win_handle = window.window_handle();
                        cx.spawn(async move |entity, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(60))
                                .await;
                            let _ = cx.update_window(win_handle, |_, window, cx| {
                                if !window.is_window_active()
                                    && is_current_process_main_window_iconic()
                                {
                                    let _ = entity.update(cx, |app, _cx| {
                                        if app.prefs.minimize_to_tray && app.tray.is_some() {
                                            let _ = hide_current_process_main_window();
                                        }
                                    });
                                }
                            });
                        })
                        .detach();
                    }
                }
            }
        });
        app._subscriptions.push(activation_sub);
        app.sync_tray_controller(window, cx);

        app
    }
}

/// Pre-warms Windows COM drag-drop registration (`CLSID_DragDropHelper`) and the shared
/// DirectWrite system font collection in parallel while the main thread initializes D3D11/DXGI.
pub(super) fn prewarm_ui_subsystems() {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::core::{GUID, IUnknown};

    const CLSID_DRAG_DROP_HELPER: GUID = GUID::from_u128(0x4657_278a_411b_11d2_839a_00c0_4fd9_18d0);

    // SAFETY: Balanced COM initialization/cleanup on this dedicated background thread.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    if com_ok {
        // SAFETY: Instantiates and immediately drops `CLSID_DragDropHelper` to load its
        // in-proc server (`shell32.dll`) concurrently with D3D11 device setup.
        if let Ok(helper) = unsafe {
            CoCreateInstance::<_, IUnknown>(&CLSID_DRAG_DROP_HELPER, None, CLSCTX_INPROC_SERVER)
        } {
            drop(helper);
        }
        // SAFETY: Paired with successful `CoInitializeEx` on this thread.
        unsafe {
            CoUninitialize();
        }
    }

    // SAFETY: Creates the process-shared DirectWrite factory and touches the system font
    // collection ALPC cache without retaining COM ownership.
    if let Ok(factory) =
        unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) }
    {
        let mut collection = None;
        // SAFETY: Reads the cached system font collection pointer.
        let _ = unsafe { factory.GetSystemFontCollection(&mut collection, false) };
        drop(collection);
        drop(factory);
    }
}
