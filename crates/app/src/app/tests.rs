use sys_core::ifeo::IFEO_LAUNCHED_FLAG;
use sys_core::process::{ProcessKey, ProcessSortColumn};
use sys_core::snapshot::SystemSnapshot;

use crate::i18n::Language;
use crate::process_model::UiSortColumn;

use super::keyboard::step_selectable_index;
use super::launch::{ELEVATED_HANDOFF_ARG, NATIVE_TASKMGR_ARG};
use super::tray::format_tray_tooltip;
use super::*;

#[test]
fn smooth_wheel_scrolls_from_top_and_clamps_boundaries() {
    // Normal downward wheel tick from top (0.0)
    let (pre, target) = compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, -60.0, 500.0).unwrap();
    assert!((pre - 0.0).abs() < f32::EPSILON);
    assert!((target - (-60.0)).abs() < f32::EPSILON);

    // Scrolling UP at the top boundary is a no-op (no bounce)
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, 60.0, 500.0).is_none());

    // Scrolling DOWN at the bottom boundary is a no-op (no bounce)
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, -500.0, -60.0, 500.0).is_none());

    // Scrolling UP from bottom works cleanly
    let (pre, target) = compute_smooth_wheel_target(false, 0.0, 0.0, -500.0, 60.0, 500.0).unwrap();
    assert!((pre - (-500.0)).abs() < f32::EPSILON);
    assert!((target - (-440.0)).abs() < f32::EPSILON);
}

#[test]
fn smooth_wheel_accumulates_mid_animation_and_clamps_shrinking_list() {
    // Rapid second wheel tick while halfway between 0 and -60
    let (pre, target) = compute_smooth_wheel_target(true, -25.0, -60.0, 0.0, -60.0, 500.0).unwrap();
    assert!((pre - (-25.0)).abs() < f32::EPSILON);
    assert!((target - (-120.0)).abs() < f32::EPSILON);

    // List shrinks mid-animation so previous offset exceeds new max_y
    let (pre, target) =
        compute_smooth_wheel_target(true, -400.0, -450.0, -400.0, 60.0, 200.0).unwrap();
    assert!((pre - (-200.0)).abs() < f32::EPSILON);
    assert!((target - (-140.0)).abs() < f32::EPSILON);
}

#[test]
fn smooth_wheel_rejects_degenerate_and_non_finite_inputs() {
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, -60.0, 0.0).is_none());
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, -60.0, 0.5).is_none());
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, 0.1, 500.0).is_none());
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, f32::NAN, 500.0).is_none());
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, f32::INFINITY, 500.0).is_none());
    assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, -60.0, f32::NAN).is_none());
}

#[test]
fn scalar_anim_stationary_is_inactive_and_between_stays_bounded() {
    let s = ScalarAnim::stationary(-120.0);
    assert!(!s.is_active());
    assert!((s.value() - (-120.0)).abs() < 0.001);

    let a = ScalarAnim::between(0.0, -100.0, 130.0);
    let v = a.value();
    assert!((-100.0..=0.0).contains(&v));
}

#[test]
fn run_task_dialog_state_claims_submit_exactly_once() {
    let mut st = RunTaskDialogState::default();
    assert!(!st.submitted);
    assert!(st.try_claim_submit());
    assert!(st.submitted);
    assert!(!st.try_claim_submit());
}

#[test]
fn effective_group_by_type_ungroups_metric_sorts_unless_explicitly_overridden() {
    let cpu = UiSortColumn::Core(ProcessSortColumn::Cpu);
    let mem = UiSortColumn::Core(ProcessSortColumn::MemoryPrivate);
    let name = UiSortColumn::Core(ProcessSortColumn::Name);

    // Default startup (CPU sort, pref=true, no override): ungrouped so high-CPU background
    // processes (like webwallpaper64.exe) appear directly at the top!
    assert!(!effective_group_by_type_for_sort(true, None, cpu));
    assert!(!effective_group_by_type_for_sort(true, None, mem));
    assert!(!effective_group_by_type_for_sort(
        true,
        None,
        UiSortColumn::Gpu
    ));

    // Name sort honors persisted preference.
    assert!(effective_group_by_type_for_sort(true, None, name));
    assert!(!effective_group_by_type_for_sort(false, None, name));

    // Explicit toolbar/settings override always wins.
    assert!(effective_group_by_type_for_sort(true, Some(true), cpu));
    assert!(effective_group_by_type_for_sort(true, Some(true), mem));
    assert!(!effective_group_by_type_for_sort(true, Some(false), name));
}

#[test]
fn perf_frame_interval_and_footer_uptime_adapt_to_view_and_width() {
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Cpu, CpuChartView::Overall, false),
        PERF_CHART_FRAME_INTERVAL
    );
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Cpu, CpuChartView::PerCore, false),
        PERF_PER_CORE_FRAME_INTERVAL
    );
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Gpu(0), CpuChartView::PerCore, false),
        PERF_CHART_FRAME_INTERVAL
    );
    // Eco 1 FPS charts mode paces all Performance charts to 1000ms.
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Cpu, CpuChartView::Overall, true),
        PERF_ECO_FRAME_INTERVAL
    );
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Cpu, CpuChartView::PerCore, true),
        PERF_ECO_FRAME_INTERVAL
    );
    assert_eq!(
        perf_chart_frame_interval(&PerfResource::Gpu(0), CpuChartView::Overall, true),
        PERF_ECO_FRAME_INTERVAL
    );

    assert!(!footer_shows_uptime(900.0));
    assert!(!footer_shows_uptime(979.0));
    assert!(footer_shows_uptime(980.0));
    assert!(footer_shows_uptime(1260.0));

    // Active Performance tab or active Split View animates when focused, unpaused, and sequence > 1.
    assert!(perf_chart_should_animate(true, true, false, 5));
    assert!(!perf_chart_should_animate(false, true, false, 5));
    assert!(!perf_chart_should_animate(true, false, false, 5));
    assert!(!perf_chart_should_animate(true, true, true, 5));
    assert!(!perf_chart_should_animate(true, true, false, 1));
}

#[test]
fn handle_scan_coalesces_refreshes_and_stops_when_invalidated() {
    let mut state = InspectorState::default();
    let (first, scan) = state.begin_handle_scan().unwrap();
    assert!(state.begin_handle_scan().is_none());
    assert_eq!(state.handles_gen, first);
    state.release_threads();
    assert!(scan.upgrade().is_some());
    state.release_handles();
    assert!(scan.upgrade().is_none());
    let (second, scan) = state.begin_handle_scan().unwrap();
    assert_ne!(first, second);
    state.reset_for_target(None);
    assert!(scan.upgrade().is_none());
    let (_, scan) = state.begin_handle_scan().unwrap();
    state.release_all_payloads();
    assert!(scan.upgrade().is_none());
}

#[test]
fn inspector_state_per_tab_generations_stay_isolated_and_reset_together() {
    let mut st = InspectorState {
        active_tab: InspectorTab::Handles,
        handle_filter: HandleTypeFilter::File,
        memory_filter: MemoryRegionFilter::Alerts,
        env_expanded: true,
        privs_expanded: true,
        ..InspectorState::default()
    };

    let g_ov = st.next_overview_gen();
    let g_th = st.next_threads_gen();
    let g_mo = st.next_modules_gen();
    let g_so = st.next_sockets_gen();
    let g_ha = st.next_handles_gen();
    let g_me = st.next_memory_gen();

    // Refreshing Modules must not invalidate Threads/Handles/Memory/etc.
    let g_mo2 = st.next_modules_gen();
    assert_ne!(g_mo2, g_mo);
    assert_eq!(st.overview_gen, g_ov);
    assert_eq!(st.threads_gen, g_th);
    assert_eq!(st.sockets_gen, g_so);
    assert_eq!(st.handles_gen, g_ha);
    assert_eq!(st.memory_gen, g_me);

    // Switching target invalidates all six tabs while preserving user tab & filter chips.
    let key = ProcessKey {
        pid: 4242,
        create_time_100ns: 123_456,
    };
    st.reset_for_target(Some(key));
    assert_eq!(st.target_key, Some(key));
    assert_eq!(st.active_tab, InspectorTab::Handles);
    assert_eq!(st.handle_filter, HandleTypeFilter::File);
    assert_eq!(st.memory_filter, MemoryRegionFilter::Alerts);
    assert!(!st.env_expanded);
    assert!(!st.privs_expanded);
    assert_ne!(st.overview_gen, g_ov);
    assert_ne!(st.threads_gen, g_th);
    assert_ne!(st.modules_gen, g_mo2);
    assert_ne!(st.sockets_gen, g_so);
    assert_ne!(st.handles_gen, g_ha);
    assert_ne!(st.memory_gen, g_me);

    // Releasing heavy payloads bumps list generations and drops payloads back to Idle.
    st.handles = LoadState::Loading;
    st.memory_map = LoadState::Loading;
    st.modules = LoadState::Loading;
    st.modules_sig_verifying = true;
    let pre_rel_mem = st.memory_gen;
    let pre_rel_ha = st.handles_gen;
    st.release_heavy_payloads();
    assert!(matches!(st.handles, LoadState::Idle));
    assert!(matches!(st.memory_map, LoadState::Idle));
    assert!(matches!(st.modules, LoadState::Idle));
    assert!(!st.modules_sig_verifying);
    assert_ne!(st.memory_gen, pre_rel_mem);
    assert_ne!(st.handles_gen, pre_rel_ha);

    // Individual tab release helpers drop only their own payload.
    st.handles = LoadState::Loading;
    st.memory_map = LoadState::Loading;
    st.release_handles();
    assert!(matches!(st.handles, LoadState::Idle));
    assert!(matches!(st.memory_map, LoadState::Loading));
    st.release_memory();
    assert!(matches!(st.memory_map, LoadState::Idle));
}

#[test]
fn can_dump_process_blocks_system_and_self_pids() {
    assert!(!can_dump_process(0));
    assert!(!can_dump_process(4));
    assert!(!can_dump_process(std::process::id()));
    // A non-system PID distinct from our own process is eligible.
    let other_pid = if std::process::id() == 4242 {
        4244
    } else {
        4242
    };
    assert!(can_dump_process(other_pid));
}

#[test]
fn elevation_relaunch_args_roundtrip_all_tabs_and_flags() {
    let all_tabs = [
        ActiveTab::Processes,
        ActiveTab::Performance,
        ActiveTab::AppHistory,
        ActiveTab::Startup,
        ActiveTab::Users,
        ActiveTab::Details,
        ActiveTab::Services,
        ActiveTab::Settings,
    ];

    for tab in all_tabs {
        let args = build_elevation_relaunch_args(tab, false);
        let opts = LaunchOptions::from_args(&args, false);
        assert_eq!(opts.initial_tab, tab);
        assert!(opts.elevated_handoff);
        assert!(opts.no_shift_bypass);
        assert!(!opts.allow_multiple);
        assert!(!opts.native_taskmgr);

        let args_multi = build_elevation_relaunch_args(tab, true);
        let opts_multi = LaunchOptions::from_args(&args_multi, false);
        assert_eq!(opts_multi.initial_tab, tab);
        assert!(opts_multi.allow_multiple);
        assert!(opts_multi.elevated_handoff);
    }

    // Legacy substring tab invocation and env override remain supported.
    let legacy = LaunchOptions::from_args(&["--performance".to_string()], true);
    assert_eq!(legacy.initial_tab, ActiveTab::Performance);
    assert!(legacy.allow_multiple);
    assert!(!legacy.elevated_handoff);

    // Edge cases: empty args, unknown tab slug, case-insensitive slug, handoff-only flag.
    let empty = LaunchOptions::from_args(&[], false);
    assert_eq!(empty.initial_tab, ActiveTab::Processes);
    assert!(!empty.elevated_handoff);

    let unknown = LaunchOptions::from_args(&["--tab=unknown".to_string()], false);
    assert_eq!(unknown.initial_tab, ActiveTab::Processes);

    let upper = LaunchOptions::from_args(&["--TAB=SERVICES".to_string()], false);
    assert_eq!(upper.initial_tab, ActiveTab::Services);

    let unknown_then_valid = LaunchOptions::from_args(
        &["--tab=unknown".to_string(), "--tab=services".to_string()],
        false,
    );
    assert_eq!(unknown_then_valid.initial_tab, ActiveTab::Services);

    let spaced = LaunchOptions::from_args(&["--tab".to_string(), "details".to_string()], false);
    assert_eq!(spaced.initial_tab, ActiveTab::Details);

    // Windows file paths (e.g. IFEO `C:\Users\...\taskmgr.exe`) must never hijack tab selection.
    assert_eq!(
        ActiveTab::from_cli_args(&[r"C:\Users\alice\Desktop\services_tool.exe".to_string()]),
        None
    );
    assert_eq!(
        ActiveTab::from_cli_args(&[r"C:\Windows\System32\taskmgr.exe".to_string()]),
        None
    );

    let handoff_only = LaunchOptions::from_args(&[ELEVATED_HANDOFF_ARG.to_string()], false);
    assert_eq!(handoff_only.initial_tab, ActiveTab::Processes);
    assert!(handoff_only.elevated_handoff);
    assert!(!handoff_only.ifeo_launched);
    assert_eq!(handoff_only.headless, None);
}

#[test]
fn launch_options_strip_ifeo_args_and_preserve_tabs_and_escape_hatch() {
    // Typical Windows Ctrl+Shift+Esc IFEO invocation with injected Taskmgr.exe path and /7.
    let ctrl_shift_esc = LaunchOptions::from_args(
        &[
            IFEO_LAUNCHED_FLAG.to_string(),
            r"C:\Windows\System32\Taskmgr.exe".to_string(),
            "/7".to_string(),
        ],
        false,
    );
    assert!(ctrl_shift_esc.ifeo_launched);
    assert_eq!(ctrl_shift_esc.initial_tab, ActiveTab::Processes);
    assert_eq!(ctrl_shift_esc.headless, None);
    assert!(!ctrl_shift_esc.native_taskmgr);
    assert!(ctrl_shift_esc.cleaned_args.is_empty());

    // Quoted taskmgr.exe path + /4 switch + explicit rustmgr tab flag.
    let with_tab = LaunchOptions::from_args(
        &[
            IFEO_LAUNCHED_FLAG.to_string(),
            r#""C:\Windows\System32\taskmgr.exe""#.to_string(),
            "/4".to_string(),
            "--tab=performance".to_string(),
        ],
        false,
    );
    assert!(with_tab.ifeo_launched);
    assert_eq!(with_tab.initial_tab, ActiveTab::Performance);
    assert_eq!(with_tab.cleaned_args, vec!["--tab=performance".to_string()]);
    assert_eq!(
        ActiveTab::from_cli_args(&[
            IFEO_LAUNCHED_FLAG.to_string(),
            r"C:\Windows\System32\taskmgr.exe".to_string(),
            "/4".to_string(),
            "--tab=services".to_string(),
        ]),
        Some(ActiveTab::Services)
    );

    // Native Task Manager escape-hatch CLI flag (also used by Tier 3 elevated trampoline).
    let native = LaunchOptions::from_args(
        &[
            NATIVE_TASKMGR_ARG.to_string(),
            NO_SHIFT_BYPASS_ARG.to_string(),
        ],
        false,
    );
    assert!(native.native_taskmgr);
    assert!(native.no_shift_bypass);
    assert_eq!(native.headless, None);
    assert!(!native.ifeo_launched);
}

#[test]
fn launch_options_parse_all_headless_elevated_trampolines() {
    let en = LaunchOptions::from_args(
        &[ENABLE_IFEO_ARG.to_string(), NO_SHIFT_BYPASS_ARG.to_string()],
        false,
    );
    assert_eq!(en.headless, Some(HeadlessCommand::EnableIfeo));
    assert!(en.no_shift_bypass);
    assert_eq!(en.initial_tab, ActiveTab::Processes);

    let dis = LaunchOptions::from_args(&[DISABLE_IFEO_ARG.to_string()], false);
    assert_eq!(
        dis.headless,
        Some(HeadlessCommand::DisableIfeo { force: false })
    );

    let dis_force = LaunchOptions::from_args(
        &[
            "--DISABLE-IFEO".to_string(),
            "--FORCE".to_string(),
            NO_SHIFT_BYPASS_ARG.to_string(),
        ],
        false,
    );
    assert_eq!(
        dis_force.headless,
        Some(HeadlessCommand::DisableIfeo { force: true })
    );

    let install = LaunchOptions::from_args(&[INSTALL_SERVICE_ARG.to_string()], false);
    assert_eq!(install.headless, Some(HeadlessCommand::InstallService));

    let start = LaunchOptions::from_args(&[START_SERVICE_ARG.to_string()], false);
    assert_eq!(start.headless, Some(HeadlessCommand::StartService));

    let stop = LaunchOptions::from_args(&[STOP_SERVICE_ARG.to_string()], false);
    assert_eq!(stop.headless, Some(HeadlessCommand::StopService));

    let uninstall = LaunchOptions::from_args(&[UNINSTALL_SERVICE_ARG.to_string()], false);
    assert_eq!(uninstall.headless, Some(HeadlessCommand::UninstallService));

    // None of the headless flags should be mistaken for tab slugs.
    for flag in [
        ENABLE_IFEO_ARG,
        DISABLE_IFEO_ARG,
        FORCE_ARG,
        INSTALL_SERVICE_ARG,
        START_SERVICE_ARG,
        STOP_SERVICE_ARG,
        UNINSTALL_SERVICE_ARG,
    ] {
        assert_eq!(ActiveTab::from_cli_args(&[flag.to_string()]), None);
    }
}

#[test]
fn service_transport_error_distinguishes_pipe_failures_from_policy_denials() {
    assert!(is_service_transport_error(&sys_core::SysError::NotFound {
        context: r"CreateFileW('\\.\pipe\rustmgr_svc_v1')".to_string(),
    }));
    assert!(is_service_transport_error(&sys_core::SysError::Timeout {
        context: "ReadFile(service pipe)".to_string(),
    }));
    assert!(is_service_transport_error(&sys_core::SysError::Io(
        std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"),
    )));
    assert!(!is_service_transport_error(
        &sys_core::SysError::AccessDenied {
            context: "protected system process".to_string(),
        }
    ));
    assert!(!is_service_transport_error(&sys_core::SysError::NotFound {
        context: "process 1234".to_string(),
    }));
    assert!(!is_service_transport_error(
        &sys_core::SysError::InvalidInput("bad pid".to_string())
    ));
}

#[test]
fn window_title_reflects_elevation_and_language() {
    assert_eq!(window_title_for_elevation(false, Language::En), "rustmgr");
    assert_eq!(window_title_for_elevation(false, Language::Ru), "rustmgr");
    assert_eq!(
        window_title_for_elevation(true, Language::En),
        "rustmgr (Administrator)"
    );
    assert_eq!(
        window_title_for_elevation(true, Language::Ru),
        "rustmgr (Администратор)"
    );
}

#[test]
fn step_selectable_index_skips_headers_and_clamps_bounds() {
    // Row 0 = header, rows 1..=2 = selectable, row 3 = header, row 4 = selectable, row 5 = exiting.
    let is_sel = |i: usize| matches!(i, 1 | 2 | 4);
    assert_eq!(step_selectable_index(6, None, 1, is_sel), Some(1));
    assert_eq!(step_selectable_index(6, None, -1, is_sel), Some(4));
    assert_eq!(step_selectable_index(6, Some(2), 1, is_sel), Some(4));
    assert_eq!(step_selectable_index(6, Some(4), -1, is_sel), Some(2));
    assert_eq!(step_selectable_index(6, Some(4), 10, is_sel), Some(4));
    assert_eq!(step_selectable_index(6, Some(1), -10, is_sel), Some(1));
    assert_eq!(
        step_selectable_index(6, Some(2), isize::MIN, is_sel),
        Some(1)
    );
    assert_eq!(
        step_selectable_index(6, Some(1), isize::MAX, is_sel),
        Some(4)
    );
    assert_eq!(step_selectable_index(0, None, 1, |_| true), None);
}

#[test]
fn should_ctrl_freeze_requires_active_process_tab_without_inputs_or_dialogs() {
    assert!(should_ctrl_freeze(
        true,
        false,
        true,
        false,
        false,
        ActiveTab::Processes
    ));
    assert!(should_ctrl_freeze(
        true,
        false,
        true,
        false,
        false,
        ActiveTab::Details
    ));
    assert!(!should_ctrl_freeze(
        false,
        false,
        true,
        false,
        false,
        ActiveTab::Processes
    ));
    assert!(!should_ctrl_freeze(
        true,
        true,
        true,
        false,
        false,
        ActiveTab::Processes
    ));
    assert!(!should_ctrl_freeze(
        true,
        false,
        false,
        false,
        false,
        ActiveTab::Processes
    ));
    assert!(!should_ctrl_freeze(
        true,
        false,
        true,
        true,
        false,
        ActiveTab::Processes
    ));
    assert!(!should_ctrl_freeze(
        true,
        false,
        true,
        false,
        true,
        ActiveTab::Processes
    ));
    assert!(!should_ctrl_freeze(
        true,
        false,
        true,
        false,
        false,
        ActiveTab::Performance
    ));
}

#[test]
fn format_tray_tooltip_contains_cpu_ram_and_gpu_percentages() {
    let mut snap = SystemSnapshot::default();
    snap.cpu.total_percent = 12.4;
    snap.memory.usage_percent = 54.6;
    snap.gpu.overall_percent = 3.2;

    let tip_en = format_tray_tooltip(&snap, Language::En);
    assert!(tip_en.contains("rustmgr"));
    assert!(tip_en.contains("CPU 12%"));
    assert!(tip_en.contains("RAM 55%"));
    assert!(tip_en.contains("GPU 3%"));

    let tip_ru = format_tray_tooltip(&snap, Language::Ru);
    assert!(tip_ru.contains("ЦП 12%"));
    assert!(tip_ru.contains("ОЗУ 55%"));
    assert!(tip_ru.contains("GPU 3%"));
}

#[test]
fn inspector_state_release_all_payloads_clears_overview_and_heavy_tabs() {
    let mut st = InspectorState {
        active_tab: InspectorTab::Overview,
        peb: LoadState::Loading,
        token: LoadState::AccessDenied,
        threads: LoadState::Loading,
        modules: LoadState::Loading,
        modules_sig_verifying: true,
        sockets: LoadState::Loading,
        handles: LoadState::Loading,
        memory_map: LoadState::Loading,
        env_expanded: true,
        privs_expanded: true,
        ..InspectorState::default()
    };

    let prev_gens = (
        st.overview_gen,
        st.threads_gen,
        st.modules_gen,
        st.sockets_gen,
        st.handles_gen,
        st.memory_gen,
    );
    st.release_all_payloads();

    assert!(matches!(st.peb, LoadState::Idle));
    assert!(matches!(st.token, LoadState::Idle));
    assert!(matches!(st.threads, LoadState::Idle));
    assert!(matches!(st.modules, LoadState::Idle));
    assert!(!st.modules_sig_verifying);
    assert!(matches!(st.sockets, LoadState::Idle));
    assert!(matches!(st.handles, LoadState::Idle));
    assert!(matches!(st.memory_map, LoadState::Idle));
    assert!(!st.env_expanded);
    assert!(!st.privs_expanded);
    assert_ne!(st.overview_gen, prev_gens.0);
    assert_ne!(st.threads_gen, prev_gens.1);
    assert_ne!(st.modules_gen, prev_gens.2);
    assert_ne!(st.sockets_gen, prev_gens.3);
    assert_ne!(st.handles_gen, prev_gens.4);
    assert_ne!(st.memory_gen, prev_gens.5);
}

#[test]
fn compute_collector_demand_gates_collectors_by_tab_columns_and_minimize() {
    use sys_core::poller::CollectorDemand;

    // Processes tab with GPU column visible, Split View off: only GPU PDH is active.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::Processes, false, false, true),
        CollectorDemand {
            minimized: false,
            cpu_pdh: false,
            disk_pdh: false,
            gpu_pdh: true,
            gpu_dxgi: false,
            network: false,
            perf_history: false,
            app_history: false,
        }
    );

    // Processes tab with GPU column hidden: all heavy PDH/DXGI/network collectors off.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::Processes, false, false, false),
        CollectorDemand::processes_default(false, false)
    );

    // Performance tab: full PDH + DXGI + network + rolling history.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::Performance, false, false, false),
        CollectorDemand::performance()
    );

    // Processes + Split View: identical to Performance demand.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::Processes, true, false, false),
        CollectorDemand::performance()
    );

    // AppHistory tab: only app_history active.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::AppHistory, false, false, true),
        CollectorDemand {
            minimized: false,
            cpu_pdh: false,
            disk_pdh: false,
            gpu_pdh: false,
            gpu_dxgi: false,
            network: false,
            perf_history: false,
            app_history: true,
        }
    );

    // Less-Details hides Split View and GPU column even if persisted prefs enable them.
    assert_eq!(
        collector_demand_for_state(false, ActiveTab::Processes, true, true, true),
        CollectorDemand::processes_default(false, false)
    );

    // Minimized / hidden window overrides every tab (including Performance & AppHistory).
    assert_eq!(
        collector_demand_for_state(true, ActiveTab::Performance, true, false, true),
        CollectorDemand::minimized()
    );
    assert_eq!(
        collector_demand_for_state(true, ActiveTab::AppHistory, false, false, true),
        CollectorDemand::minimized()
    );
}
