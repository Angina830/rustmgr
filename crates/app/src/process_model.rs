//! Pure, testable view-model projection turning `&[ProcessInfo]` into flat display rows
//! for Grouped, Flat, PPID-Tree, and Fuzzy-Search views.

use std::cmp::Ordering;

use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{
    ProcessCategory, ProcessInfo, ProcessKey, ProcessSearcher, ProcessSortColumn, SearchMatchField,
    SortDirection, build_flat_view, build_grouped_view, build_tree_view,
};

/// Sortable column in the Processes table (extends `sys-core`'s columns with live per-process GPU%).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiSortColumn {
    Core(ProcessSortColumn),
    Gpu,
}

impl From<ProcessSortColumn> for UiSortColumn {
    fn from(col: ProcessSortColumn) -> Self {
        Self::Core(col)
    }
}

/// Active process list presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProcessViewMode {
    #[default]
    Grouped,
    Flat,
    Tree,
}

impl ProcessViewMode {
    pub const ALL: [Self; 3] = [Self::Grouped, Self::Flat, Self::Tree];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Grouped => "Grouped",
            Self::Flat => "Flat",
            Self::Tree => "Tree",
        }
    }
}

/// Flattened virtualizable row rendered inside the process `uniform_list`.
#[derive(Debug, Clone)]
pub enum ProcessDisplayRow {
    /// Category divider in Grouped view (`Apps`, `Background processes`, `Windows processes`).
    CategoryHeader {
        category: ProcessCategory,
        group_count: usize,
        process_count: usize,
    },
    /// Collapsible multi-process executable group in Grouped view.
    GroupHeader {
        group_key: String,
        display_name: String,
        representative_index: usize,
        member_count: usize,
        expanded: bool,
        total_cpu_percent: f32,
        total_memory_private_bytes: u64,
        total_disk_bytes_per_sec: u64,
        total_gpu_percent: f32,
        total_threads: u32,
    },
    /// Individual process row (used across Flat, Search, Tree, and expanded/singleton Grouped rows).
    Process {
        index: usize,
        depth: usize,
        has_children: bool,
        expanded: bool,
        search_field: Option<SearchMatchField>,
    },
}

/// Summary of the projected process rows for status badges and counters.
#[derive(Debug, Clone, Default)]
pub struct ProjectedProcessList {
    pub rows: Vec<ProcessDisplayRow>,
    pub matched_process_count: usize,
    pub total_process_count: usize,
}

/// Borrowed inputs required to project raw processes into virtualizable display rows.
pub struct ProcessProjectionInput<'a> {
    pub processes: &'a [ProcessInfo],
    pub per_process_gpu: &'a FxHashMap<u32, f32>,
    pub view_mode: ProcessViewMode,
    pub sort_column: UiSortColumn,
    pub sort_direction: SortDirection,
    pub search_query: &'a str,
    pub expanded_groups: &'a FxHashSet<String>,
    pub collapsed_tree_nodes: &'a FxHashSet<ProcessKey>,
}

fn gpu_for(proc: &ProcessInfo, per_process_gpu: &FxHashMap<u32, f32>) -> f32 {
    let v = per_process_gpu.get(&proc.pid).copied().unwrap_or(0.0);
    if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 }
}

fn compare_by_gpu(
    a: &ProcessInfo,
    b: &ProcessInfo,
    per_process_gpu: &FxHashMap<u32, f32>,
    direction: SortDirection,
) -> Ordering {
    let ord = gpu_for(a, per_process_gpu).total_cmp(&gpu_for(b, per_process_gpu));
    let directed = match direction {
        SortDirection::Ascending => ord,
        SortDirection::Descending => ord.reverse(),
    };
    directed
        .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
        .then_with(|| a.pid.cmp(&b.pid))
}

fn build_tree_rows_by_gpu(
    processes: &[ProcessInfo],
    per_process_gpu: &FxHashMap<u32, f32>,
    direction: SortDirection,
) -> Vec<(usize, usize, usize)> {
    let mut by_pid: FxHashMap<u32, usize> =
        FxHashMap::with_capacity_and_hasher(processes.len(), Default::default());
    for (idx, p) in processes.iter().enumerate() {
        by_pid.insert(p.pid, idx);
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); processes.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (idx, p) in processes.iter().enumerate() {
        let valid_parent = if p.pid != 0 && p.parent_pid != p.pid {
            by_pid.get(&p.parent_pid).copied().filter(|&p_idx| {
                let parent = &processes[p_idx];
                parent.create_time_100ns == 0
                    || p.create_time_100ns == 0
                    || parent.create_time_100ns <= p.create_time_100ns
            })
        } else {
            None
        };
        if let Some(p_idx) = valid_parent {
            children[p_idx].push(idx);
        } else {
            roots.push(idx);
        }
    }

    roots.sort_by(|&a, &b| compare_by_gpu(&processes[a], &processes[b], per_process_gpu, direction));
    for list in &mut children {
        list.sort_by(|&a, &b| compare_by_gpu(&processes[a], &processes[b], per_process_gpu, direction));
    }

    let mut out = Vec::with_capacity(processes.len());
    let mut visited = FxHashSet::with_capacity_and_hasher(processes.len(), Default::default());
    for &root in &roots {
        let mut stack = vec![(root, 0usize)];
        while let Some((idx, depth)) = stack.pop() {
            if !visited.insert(idx) {
                continue;
            }
            let kids = &children[idx];
            out.push((idx, depth, kids.len()));
            for &kid in kids.iter().rev() {
                stack.push((kid, depth + 1));
            }
        }
    }
    if visited.len() < processes.len() {
        for (idx, kids) in children.iter().enumerate() {
            if visited.insert(idx) {
                out.push((idx, 0, kids.len()));
            }
        }
    }
    out
}

/// Projects raw processes into virtualizable display rows based on view mode, search query,
/// sorting, and expand/collapse state.
pub fn project_process_rows(
    input: ProcessProjectionInput<'_>,
    searcher: &mut ProcessSearcher,
) -> ProjectedProcessList {
    let ProcessProjectionInput {
        processes,
        per_process_gpu,
        view_mode,
        sort_column,
        sort_direction,
        search_query,
        expanded_groups,
        collapsed_tree_nodes,
    } = input;
    let total_process_count = processes.len();
    let trimmed = search_query.trim();

    // Non-empty search query always presents ranked fuzzy matches directly for instant scanning.
    if !trimmed.is_empty() {
        let matches = searcher.search(processes, trimmed);
        let matched_process_count = matches.len();
        let rows = matches
            .into_iter()
            .map(|m| ProcessDisplayRow::Process {
                index: m.index,
                depth: 0,
                has_children: false,
                expanded: false,
                search_field: Some(m.matched_field),
            })
            .collect();
        return ProjectedProcessList {
            rows,
            matched_process_count,
            total_process_count,
        };
    }

    match view_mode {
        ProcessViewMode::Flat => {
            let indices = match sort_column {
                UiSortColumn::Core(col) => build_flat_view(processes, col, sort_direction),
                UiSortColumn::Gpu => {
                    let mut idx: Vec<usize> = (0..processes.len()).collect();
                    idx.sort_by(|&a, &b| {
                        compare_by_gpu(&processes[a], &processes[b], per_process_gpu, sort_direction)
                    });
                    idx
                }
            };
            let rows = indices
                .into_iter()
                .map(|index| ProcessDisplayRow::Process {
                    index,
                    depth: 0,
                    has_children: false,
                    expanded: false,
                    search_field: None,
                })
                .collect();
            ProjectedProcessList {
                rows,
                matched_process_count: total_process_count,
                total_process_count,
            }
        }
        ProcessViewMode::Grouped => {
            let core_col = match sort_column {
                UiSortColumn::Core(col) => col,
                UiSortColumn::Gpu => ProcessSortColumn::Cpu,
            };
            let mut groups: Vec<_> = build_grouped_view(processes, core_col, sort_direction)
                .into_iter()
                .map(|mut group| {
                    if sort_column == UiSortColumn::Gpu {
                        group.member_indices.sort_by(|&a, &b| {
                            compare_by_gpu(
                                &processes[a],
                                &processes[b],
                                per_process_gpu,
                                sort_direction,
                            )
                        });
                    }
                    let total_gpu: f32 = group
                        .member_indices
                        .iter()
                        .filter_map(|&idx| processes.get(idx))
                        .map(|p| gpu_for(p, per_process_gpu))
                        .sum::<f32>()
                        .clamp(0.0, 100.0);
                    (group, total_gpu)
                })
                .collect();

            if sort_column == UiSortColumn::Gpu {
                groups.sort_by(|(ga, gpu_a), (gb, gpu_b)| {
                    ga.category
                        .cmp(&gb.category)
                        .then_with(|| {
                            let ord = gpu_a.total_cmp(gpu_b);
                            match sort_direction {
                                SortDirection::Ascending => ord,
                                SortDirection::Descending => ord.reverse(),
                            }
                        })
                        .then_with(|| ga.group_key.cmp(&gb.group_key))
                });
            }

            let mut rows = Vec::with_capacity(groups.len() + 16);

            // Pre-count groups & processes per category for section header badges.
            let mut cat_counts: [(usize, usize); 3] = [(0, 0); 3];
            for (g, _) in &groups {
                let slot = category_slot(g.category);
                cat_counts[slot].0 += 1;
                cat_counts[slot].1 += g.member_indices.len();
            }

            let mut last_category: Option<ProcessCategory> = None;
            for (group, total_gpu_percent) in groups {
                if last_category != Some(group.category) {
                    let (group_count, process_count) = cat_counts[category_slot(group.category)];
                    rows.push(ProcessDisplayRow::CategoryHeader {
                        category: group.category,
                        group_count,
                        process_count,
                    });
                    last_category = Some(group.category);
                }

                if group.member_indices.len() == 1 {
                    rows.push(ProcessDisplayRow::Process {
                        index: group.member_indices[0],
                        depth: 0,
                        has_children: false,
                        expanded: false,
                        search_field: None,
                    });
                } else {
                    let expanded = expanded_groups.contains(&group.group_key);
                    let representative_index = group.member_indices[0];
                    rows.push(ProcessDisplayRow::GroupHeader {
                        group_key: group.group_key,
                        display_name: group.display_name,
                        representative_index,
                        member_count: group.member_indices.len(),
                        expanded,
                        total_cpu_percent: group.total_cpu_percent,
                        total_memory_private_bytes: group.total_memory_private_bytes,
                        total_disk_bytes_per_sec: group.total_disk_bytes_per_sec,
                        total_gpu_percent,
                        total_threads: group.total_threads,
                    });
                    if expanded {
                        for idx in group.member_indices {
                            rows.push(ProcessDisplayRow::Process {
                                index: idx,
                                depth: 1,
                                has_children: false,
                                expanded: false,
                                search_field: None,
                            });
                        }
                    }
                }
            }

            ProjectedProcessList {
                rows,
                matched_process_count: total_process_count,
                total_process_count,
            }
        }
        ProcessViewMode::Tree => {
            let tree: Vec<(usize, usize, usize)> = match sort_column {
                UiSortColumn::Core(col) => build_tree_view(processes, col, sort_direction)
                    .into_iter()
                    .map(|n| (n.index, n.depth, n.child_count))
                    .collect(),
                UiSortColumn::Gpu => {
                    build_tree_rows_by_gpu(processes, per_process_gpu, sort_direction)
                }
            };
            let mut rows = Vec::with_capacity(tree.len());
            // When a parent at `depth` is collapsed, skip all subsequent rows with `row.depth > depth`.
            let mut hidden_below_depth: Option<usize> = None;

            for (index, depth, child_count) in tree {
                if let Some(cut_depth) = hidden_below_depth {
                    if depth > cut_depth {
                        continue;
                    }
                    hidden_below_depth = None;
                }

                let proc = &processes[index];
                let has_children = child_count > 0;
                let collapsed = has_children && collapsed_tree_nodes.contains(&proc.key());
                if collapsed {
                    hidden_below_depth = Some(depth);
                }

                rows.push(ProcessDisplayRow::Process {
                    index,
                    depth,
                    has_children,
                    expanded: has_children && !collapsed,
                    search_field: None,
                });
            }

            ProjectedProcessList {
                rows,
                matched_process_count: total_process_count,
                total_process_count,
            }
        }
    }
}

/// Clamps a floating context menu origin `(x, y)` inside `(viewport_w, viewport_h)` so
/// menus opened near the bottom or right window border remain fully visible.
#[must_use]
pub fn clamp_popup_position(
    x: f32,
    y: f32,
    popup_w: f32,
    popup_h: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32) {
    let margin = 8.0_f32;
    let max_x = (viewport_w - popup_w - margin).max(margin);
    let max_y = (viewport_h - popup_h - margin).max(margin);
    (x.clamp(margin, max_x), y.clamp(margin, max_y))
}

const fn category_slot(category: ProcessCategory) -> usize {
    match category {
        ProcessCategory::App => 0,
        ProcessCategory::Background => 1,
        ProcessCategory::Windows => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sys_core::process::ProcessStatus;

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
            name: name.to_string(),
            cpu_percent: cpu,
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
            metadata: None,
        }
    }

    #[test]
    fn grouped_view_expands_and_collapses_multi_process_groups() {
        let procs = vec![
            mock_proc(10, 1, 1, "chrome.exe", ProcessCategory::App, 3.0),
            mock_proc(11, 10, 2, "chrome.exe", ProcessCategory::App, 5.0),
            mock_proc(20, 1, 3, "svchost.exe", ProcessCategory::Windows, 0.5),
        ];
        let mut gpu = FxHashMap::default();
        gpu.insert(10, 4.0);
        gpu.insert(11, 6.0);
        let mut searcher = ProcessSearcher::new();
        let mut expanded = FxHashSet::default();
        let collapsed = FxHashSet::default();

        // Collapsed: Apps header + chrome group + Windows header + svchost singleton = 4 rows.
        let collapsed_proj = project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Grouped,
                sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
                sort_direction: SortDirection::Descending,
                search_query: "",
                expanded_groups: &expanded,
                collapsed_tree_nodes: &collapsed,
            },
            &mut searcher,
        );
        assert_eq!(collapsed_proj.rows.len(), 4);
        match &collapsed_proj.rows[1] {
            ProcessDisplayRow::GroupHeader {
                group_key,
                member_count,
                expanded,
                total_gpu_percent,
                ..
            } => {
                assert_eq!(group_key, "chrome.exe");
                assert_eq!(*member_count, 2);
                assert!(!expanded);
                assert!((*total_gpu_percent - 10.0).abs() < 0.01);
            }
            other => panic!("expected GroupHeader, got {other:?}"),
        }

        // Expanded: adds the 2 child chrome rows -> 6 rows total.
        expanded.insert("chrome.exe".to_string());
        let expanded_proj = project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Grouped,
                sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
                sort_direction: SortDirection::Descending,
                search_query: "",
                expanded_groups: &expanded,
                collapsed_tree_nodes: &collapsed,
            },
            &mut searcher,
        );
        assert_eq!(expanded_proj.rows.len(), 6);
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
        let mut collapsed = FxHashSet::default();
        collapsed.insert(procs[0].key()); // collapse explorer.exe

        let proj = project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Tree,
                sort_column: UiSortColumn::Core(ProcessSortColumn::Pid),
                sort_direction: SortDirection::Ascending,
                search_query: "",
                expanded_groups: &expanded,
                collapsed_tree_nodes: &collapsed,
            },
            &mut searcher,
        );
        // Only explorer.exe (collapsed) and notepad.exe remain visible.
        assert_eq!(proj.rows.len(), 2);
    }

    #[test]
    fn search_overrides_view_mode_with_ranked_matches() {
        let procs = vec![
            mock_proc(100, 0, 10, "firefox.exe", ProcessCategory::App, 1.0),
            mock_proc(200, 0, 20, "notepad.exe", ProcessCategory::App, 0.5),
        ];
        let gpu = FxHashMap::default();
        let mut searcher = ProcessSearcher::new();
        let expanded = FxHashSet::default();
        let collapsed = FxHashSet::default();
        let proj = project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Grouped,
                sort_column: UiSortColumn::Core(ProcessSortColumn::Cpu),
                sort_direction: SortDirection::Descending,
                search_query: "ffx",
                expanded_groups: &expanded,
                collapsed_tree_nodes: &collapsed,
            },
            &mut searcher,
        );
        assert_eq!(proj.matched_process_count, 1);
        assert_eq!(proj.total_process_count, 2);
        assert_eq!(proj.rows.len(), 1);
    }

    #[test]
    fn gpu_sort_orders_flat_grouped_and_tree_views_correctly() {
        let procs = vec![
            mock_proc(10, 0, 1, "low_gpu.exe", ProcessCategory::App, 50.0),
            mock_proc(20, 0, 2, "high_gpu.exe", ProcessCategory::App, 1.0),
            mock_proc(30, 0, 3, "mid_gpu.exe", ProcessCategory::App, 10.0),
        ];
        let mut gpu = FxHashMap::default();
        gpu.insert(10, 2.0);
        gpu.insert(20, 45.0);
        gpu.insert(30, 12.0);
        let mut searcher = ProcessSearcher::new();
        let expanded = FxHashSet::default();
        let collapsed = FxHashSet::default();

        for mode in [ProcessViewMode::Flat, ProcessViewMode::Tree] {
            let proj = project_process_rows(
                ProcessProjectionInput {
                    processes: &procs,
                    per_process_gpu: &gpu,
                    view_mode: mode,
                    sort_column: UiSortColumn::Gpu,
                    sort_direction: SortDirection::Descending,
                    search_query: "",
                    expanded_groups: &expanded,
                    collapsed_tree_nodes: &collapsed,
                },
                &mut searcher,
            );
            let ordered_pids: Vec<u32> = proj
                .rows
                .iter()
                .filter_map(|r| match r {
                    ProcessDisplayRow::Process { index, .. } => Some(procs[*index].pid),
                    _ => None,
                })
                .collect();
            assert_eq!(ordered_pids, vec![20, 30, 10], "mode={mode:?}");
        }

        let grouped = project_process_rows(
            ProcessProjectionInput {
                processes: &procs,
                per_process_gpu: &gpu,
                view_mode: ProcessViewMode::Grouped,
                sort_column: UiSortColumn::Gpu,
                sort_direction: SortDirection::Descending,
                search_query: "",
                expanded_groups: &expanded,
                collapsed_tree_nodes: &collapsed,
            },
            &mut searcher,
        );
        let grouped_pids: Vec<u32> = grouped
            .rows
            .iter()
            .filter_map(|r| match r {
                ProcessDisplayRow::Process { index, .. } => Some(procs[*index].pid),
                _ => None,
            })
            .collect();
        assert_eq!(grouped_pids, vec![20, 30, 10]);
    }

    #[test]
    fn clamp_popup_keeps_menu_within_viewport() {
        let (x, y) = clamp_popup_position(1190.0, 780.0, 220.0, 280.0, 1200.0, 800.0);
        assert!(x + 220.0 <= 1200.0);
        assert!(y + 280.0 <= 800.0);
        assert!(x >= 8.0 && y >= 8.0);
    }
}
