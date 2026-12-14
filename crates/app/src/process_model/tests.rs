use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{
    ProcessCategory, ProcessInfo, ProcessSearcher, ProcessSortColumn, ProcessStatus,
    SearchMatchField, SortDirection, process_group_key,
};

use super::anchoring::*;
use super::projection::*;
use super::*;

fn mock_proc(
    pid: u32,
    parent_pid: u32,
    create_time: i64,
    name: &str,
    category: ProcessCategory,
    cpu: f32,
) -> ProcessInfo {
    ProcessInfo {
        pid,
        parent_pid,
        create_time_100ns: create_time,
        session_id: 1,
        name: Arc::from(name),
        cpu_percent: cpu,
        cpu_time_100ns: 0,
        memory_private_bytes: 1024 * 1024,
        memory_working_set_bytes: 1024 * 1024,
        memory_peak_working_set_bytes: 1024 * 1024,
        memory_commit_bytes: 1024 * 1024,
        page_fault_count: 0,
        disk_read_bytes_per_sec: 0,
        disk_write_bytes_per_sec: 0,
        disk_other_bytes_per_sec: 0,
        total_read_bytes: 0,
        total_write_bytes: 0,
        handle_count: 10,
        thread_count: 2,
        base_priority: 8,
        status: ProcessStatus::Running,
        has_visible_window: category == ProcessCategory::App,
        category,
        username: None,
        is_elevated: None,
        metadata: None,
    }
}

#[test]
fn grouped_view_expands_collapses_and_selects_root_representative() {
    let procs = vec![
        mock_proc(10, 1, 1, "chrome.exe", ProcessCategory::App, 1.0),
        mock_proc(11, 10, 2, "chrome.exe", ProcessCategory::App, 9.0),
        mock_proc(20, 1, 3, "svchost.exe", ProcessCategory::Windows, 0.5),
        mock_proc(
            0,
            0,
            0,
            "System Idle Process",
            ProcessCategory::Windows,
            90.0,
        ),
    ];
    let mut gpu = FxHashMap::default();
    gpu.insert(10, 4.0);
    gpu.insert(11, 6.0);
    let mut searcher = ProcessSearcher::new();
    let mut expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();

    // Collapsed + exclude_idle_process=true: Apps + chrome group + Windows + svchost = 4 rows (PID 0 excluded!).
    let collapsed_proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: true,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert_eq!(collapsed_proj.rows.len(), 4);
    match &collapsed_proj.rows[1] {
        ProcessDisplayRow::GroupHeader {
            group_key,
            representative_index,
            member_count,
            expanded,
            total_gpu_percent,
            ..
        } => {
            assert_eq!(group_key, "chrome.exe");
            // Must pick root PID 10 (index 0) even though child PID 11 has higher CPU!
            assert_eq!(*representative_index, 0);
            assert_eq!(*member_count, 2);
            assert!(!expanded);
            assert!((*total_gpu_percent - 10.0).abs() < 0.01);
        }
        other => panic!("expected GroupHeader, got {other:?}"),
    }

    // Expanded: adds 2 child chrome rows -> 6 rows total.
    expanded.insert("chrome.exe".to_string());
    let expanded_proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: true,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert_eq!(expanded_proj.rows.len(), 6);
}

#[test]
fn group_by_type_false_sorts_background_above_apps_by_cpu() {
    let procs = vec![
        mock_proc(10, 1, 1, "notepad.exe", ProcessCategory::App, 0.5),
        mock_proc(
            20,
            1,
            2,
            "webwallpaper64.exe",
            ProcessCategory::Background,
            14.0,
        ),
    ];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();

    let proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    // No CategoryHeader rows; highest CPU process (`webwallpaper64.exe`, index 1) comes first!
    assert_eq!(proj.rows.len(), 2);
    match &proj.rows[0] {
        ProcessDisplayRow::Process { index, .. } => assert_eq!(*index, 1),
        other => panic!("expected Process row at index 0, got {other:?}"),
    }
}

#[test]
fn keep_selected_in_place_prevents_row_jumping_when_cpu_changes() {
    let procs_tick2 = vec![
        mock_proc(100, 1, 10, "a.exe", ProcessCategory::App, 25.0),
        mock_proc(200, 1, 20, "b.exe", ProcessCategory::App, 15.0),
        mock_proc(300, 1, 30, "selected.exe", ProcessCategory::App, 0.1), // dropped from #1 to #3!
    ];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();
    let target = PinnedTarget::Process(procs_tick2[2].key());

    let proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs_tick2,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Flat,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: Some((&target, 0)),
        },
        &mut searcher,
    );
    // `selected.exe` (PID 300) stays pinned at index 0 even though its CPU dropped to 0.1%!
    match &proj.rows[0] {
        ProcessDisplayRow::Process { index, .. } => assert_eq!(procs_tick2[*index].pid, 300),
        other => panic!("expected pinned Process row at 0, got {other:?}"),
    }
}

#[test]
fn keep_selected_in_place_anchors_expanded_child_and_tree_nodes() {
    // Case A: Expanded group child stays at anchor_idx=1 even when parent group drops below other apps!
    let procs = vec![
        mock_proc(10, 1, 1, "chrome.exe", ProcessCategory::App, 0.2),
        mock_proc(11, 10, 2, "chrome.exe", ProcessCategory::App, 0.1),
        mock_proc(20, 1, 3, "heavy1.exe", ProcessCategory::App, 30.0),
        mock_proc(30, 1, 4, "heavy2.exe", ProcessCategory::App, 20.0),
    ];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let mut expanded = FxHashSet::default();
    expanded.insert("chrome.exe".to_string());
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();
    // Child PID 10 was previously at index 1 (header=0, child=1).
    let target = PinnedTarget::Process(procs[0].key());

    let proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: Some((&target, 1)),
        },
        &mut searcher,
    );
    match &proj.rows[1] {
        ProcessDisplayRow::Process { index, .. } => {
            assert_eq!(
                procs[*index].pid, 10,
                "expanded child must stay anchored at 1"
            );
        }
        other => panic!("expected expanded child at index 1, got {other:?}"),
    }

    // Case B: Tree mode keeps selected root + descendants pinned at index 0!
    let tree_procs = vec![
        mock_proc(100, 0, 10, "parent.exe", ProcessCategory::App, 0.1),
        mock_proc(101, 100, 11, "child.exe", ProcessCategory::App, 0.1),
        mock_proc(200, 0, 20, "busy.exe", ProcessCategory::App, 45.0),
    ];
    let tree_target = PinnedTarget::Process(tree_procs[0].key());
    let tree_proj = project_process_rows(
        ProcessProjectionInput {
            processes: &tree_procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Tree,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &FxHashSet::default(),
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: Some((&tree_target, 0)),
        },
        &mut searcher,
    );
    match (&tree_proj.rows[0], &tree_proj.rows[1]) {
        (
            ProcessDisplayRow::Process {
                index: i0,
                depth: 0,
                ..
            },
            ProcessDisplayRow::Process {
                index: i1,
                depth: 1,
                ..
            },
        ) => {
            assert_eq!(tree_procs[*i0].pid, 100);
            assert_eq!(tree_procs[*i1].pid, 101);
        }
        other => panic!("expected parent+child subtree pinned at 0..2, got {other:?}"),
    }
}

#[test]
fn tree_view_hides_nested_descendants_when_parent_collapsed() {
    let procs = vec![
        mock_proc(100, 0, 10, "explorer.exe", ProcessCategory::App, 1.0),
        mock_proc(200, 100, 20, "cmd.exe", ProcessCategory::App, 0.5),
        mock_proc(300, 200, 30, "ping.exe", ProcessCategory::App, 0.1),
        mock_proc(400, 0, 40, "notepad.exe", ProcessCategory::App, 0.2),
    ];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let mut collapsed = FxHashSet::default();
    collapsed.insert(procs[0].key());

    let proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Tree,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Pid),
            sort_direction: SortDirection::Ascending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert_eq!(proj.rows.len(), 2);
}

#[test]
fn port_search_projects_matching_socket_owners_with_port_badge() {
    let procs = vec![
        mock_proc(100, 0, 10, "node.exe", ProcessCategory::App, 1.0),
        mock_proc(200, 0, 20, "notepad.exe", ProcessCategory::App, 0.2),
    ];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();
    let mut port_pids = FxHashSet::default();
    port_pids.insert(100);

    let proj = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: ":3000",
            port_match_pids: Some(&port_pids),
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: true,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert_eq!(proj.rows.len(), 1);
    assert_eq!(proj.matched_process_count, 1);
    match &proj.rows[0] {
        ProcessDisplayRow::Process {
            index,
            search_field,
            ..
        } => {
            assert_eq!(procs[*index].pid, 100);
            assert_eq!(*search_field, Some(SearchMatchField::Port));
        }
        other => panic!("expected Port-matched Process row, got {other:?}"),
    }
}

#[test]
fn process_group_key_expands_exe_path_group_and_locates_child_row() {
    use std::path::PathBuf;
    use std::sync::Arc;
    use sys_core::process::ProcessMetadata;

    let meta = Arc::new(ProcessMetadata {
        exe_path: Some(PathBuf::from(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        )),
        file_description: Some("Windows PowerShell".to_string()),
        ..ProcessMetadata::default()
    });
    let mut p1 = mock_proc(100, 1, 10, "powershell.exe", ProcessCategory::App, 1.0);
    p1.metadata = Some(Arc::clone(&meta));
    let mut p2 = mock_proc(200, 1, 20, "powershell.exe", ProcessCategory::App, 0.5);
    p2.metadata = Some(meta);
    let procs = vec![p1, p2];

    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();
    let target = PinnedTarget::Process(procs[1].key());

    // Regression check: expanding by `name` alone fails when `exe_path` metadata is present!
    let mut wrong_expanded = FxHashSet::default();
    wrong_expanded.insert("powershell.exe".to_string());
    let proj_wrong = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &wrong_expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert!(
        find_target_row_index(&proj_wrong.rows, &procs, &target).is_none(),
        "non-representative child stays hidden if expanded_groups uses raw image name"
    );

    // Expanding by canonical `process_group_key(&procs[1])` reveals and locates child PID 200!
    let mut expanded = FxHashSet::default();
    expanded.insert(process_group_key(&procs[1]));
    let proj_ok = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Grouped,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
            sort_direction: SortDirection::Descending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::All,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    let idx = find_target_row_index(&proj_ok.rows, &procs, &target)
        .expect("canonical group key must expand group and reveal child PID 200");
    assert!(matches!(
        proj_ok.rows[idx],
        ProcessDisplayRow::Process {
            index: 1,
            depth: 1,
            ..
        }
    ));
}

#[test]
fn quick_filters_and_exiting_rows_project_across_views() {
    let mut active = mock_proc(10, 1, 1, "active.exe", ProcessCategory::App, 4.2);
    active.is_elevated = Some(true);

    let mut suspended = mock_proc(20, 10, 2, "suspended.exe", ProcessCategory::App, 0.0);
    suspended.status = ProcessStatus::Suspended;

    let mut eco = mock_proc(30, 1, 3, "eco.exe", ProcessCategory::Background, 0.2);
    eco.status = ProcessStatus::EfficiencyMode;

    let mut exited = mock_proc(40, 1, 4, "gone.exe", ProcessCategory::App, 2.0);
    exited.is_elevated = Some(true);

    let procs = vec![active, suspended, eco];
    let gpu = FxHashMap::default();
    let mut searcher = ProcessSearcher::new();
    let expanded = FxHashSet::default();
    let anims = FxHashMap::default();
    let collapsed = FxHashSet::default();
    let exiting = vec![(exited, 0.65)];

    let run_flat = |filter: ProcessQuickFilter, searcher: &mut ProcessSearcher| {
        project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Flat,
                sort_column: UiSortColumn::Core(ProcessSortColumn::Pid),
                sort_direction: SortDirection::Ascending,
                search_query: "",
                port_match_pids: None,
                quick_filter: filter,
                exiting_rows: &exiting,
                expanded_groups: &expanded,
                group_anim_progress: &anims,
                collapsed_tree_nodes: &collapsed,
                group_by_type: false,
                exclude_idle_process: true,
                pinned_anchor: None,
            },
            searcher,
        )
    };

    // `All` shows 3 live + 1 Exiting ghost row.
    let all = run_flat(ProcessQuickFilter::All, &mut searcher);
    assert_eq!(all.matched_process_count, 3);
    assert_eq!(all.total_process_count, 3);
    assert_eq!(all.rows.len(), 4);
    assert!(matches!(
        all.rows[3],
        ProcessDisplayRow::Exiting { fade, .. } if (fade - 0.65).abs() < 0.01
    ));

    // `ActiveCpu`: matches `active.exe` + `gone.exe` (both >= 0.5%).
    let active_cpu = run_flat(ProcessQuickFilter::ActiveCpu, &mut searcher);
    assert_eq!(active_cpu.matched_process_count, 1);
    assert_eq!(active_cpu.total_process_count, 3);
    assert_eq!(active_cpu.rows.len(), 2);

    // `Suspended`: only `suspended.exe`; `gone.exe` does not match Suspended.
    let susp = run_flat(ProcessQuickFilter::Suspended, &mut searcher);
    assert_eq!(susp.matched_process_count, 1);
    assert_eq!(susp.rows.len(), 1);
    assert!(matches!(
        susp.rows[0],
        ProcessDisplayRow::Process { index: 1, .. }
    ));

    // `EcoMode`: only `eco.exe`.
    let eco_proj = run_flat(ProcessQuickFilter::EcoMode, &mut searcher);
    assert_eq!(eco_proj.matched_process_count, 1);
    assert_eq!(eco_proj.rows.len(), 1);
    assert!(matches!(
        eco_proj.rows[0],
        ProcessDisplayRow::Process { index: 2, .. }
    ));

    // `Elevated`: matches `active.exe` + elevated `gone.exe`.
    let elev_proj = run_flat(ProcessQuickFilter::Elevated, &mut searcher);
    assert_eq!(elev_proj.matched_process_count, 1);
    assert_eq!(elev_proj.rows.len(), 2);

    // Tree view preserves ancestor (`active.exe`, pid 10) when child (`suspended.exe`, pid 20) matches!
    let tree_susp = project_process_rows(
        ProcessProjectionInput {
            processes: &procs,
            per_process_gpu: &gpu,
            view_mode: ProcessViewMode::Tree,
            sort_column: UiSortColumn::Core(ProcessSortColumn::Pid),
            sort_direction: SortDirection::Ascending,
            search_query: "",
            port_match_pids: None,
            quick_filter: ProcessQuickFilter::Suspended,
            exiting_rows: &[],
            expanded_groups: &expanded,
            group_anim_progress: &anims,
            collapsed_tree_nodes: &collapsed,
            group_by_type: false,
            exclude_idle_process: true,
            pinned_anchor: None,
        },
        &mut searcher,
    );
    assert_eq!(tree_susp.rows.len(), 2);
    assert!(matches!(
        (&tree_susp.rows[0], &tree_susp.rows[1]),
        (
            ProcessDisplayRow::Process {
                index: 0,
                depth: 0,
                ..
            },
            ProcessDisplayRow::Process {
                index: 1,
                depth: 1,
                ..
            }
        )
    ));
}
