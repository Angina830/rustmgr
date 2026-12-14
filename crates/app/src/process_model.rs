//! Pure, testable view-model projection turning `&[ProcessInfo]` into flat display rows
//! for Grouped, Flat, PPID-Tree, Less-Details, and Fuzzy-Search views — with optional
//! `group_by_type`, `exclude_idle_process`, smooth group expand/collapse progression,
//! and `keep_selected_in_place` row anchoring.

use std::cmp::Ordering;

use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{
    ProcessCategory, ProcessInfo, ProcessKey, ProcessSearcher, ProcessSortColumn, ProcessStatus,
    SearchMatchField, SortDirection, build_flat_view, build_grouped_view, build_tree_view,
    process_group_key,
};

use crate::i18n::{Language, tr};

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
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Grouped => "grouped",
            Self::Flat => "flat",
            Self::Tree => "tree",
        }
    }

    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "grouped" => Some(Self::Grouped),
            "flat" => Some(Self::Flat),
            "tree" => Some(Self::Tree),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label_i18n(self, lang: Language) -> &'static str {
        let s = tr(lang);
        match self {
            Self::Grouped => s.view_grouped,
            Self::Flat => s.view_flat,
            Self::Tree => s.view_tree,
        }
    }
}

/// Compact one-click process filter shown as a funnel dropdown beside the search box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProcessQuickFilter {
    #[default]
    All,
    ActiveCpu,
    Suspended,
    EcoMode,
    Elevated,
}

impl ProcessQuickFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::ActiveCpu,
        Self::Suspended,
        Self::EcoMode,
        Self::Elevated,
    ];

    /// Minimum CPU percentage for the `Active CPU` quick filter.
    pub const ACTIVE_CPU_MIN_PERCENT: f32 = 0.5;

    #[must_use]
    pub fn matches(self, proc: &ProcessInfo) -> bool {
        match self {
            Self::All => true,
            Self::ActiveCpu => proc.cpu_percent >= Self::ACTIVE_CPU_MIN_PERCENT,
            Self::Suspended => proc.status == ProcessStatus::Suspended,
            Self::EcoMode => proc.status == ProcessStatus::EfficiencyMode,
            Self::Elevated => proc.is_elevated == Some(true),
        }
    }

    #[must_use]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::All)
    }

    #[must_use]
    pub const fn label_i18n(self, lang: Language) -> &'static str {
        let s = tr(lang);
        match self {
            Self::All => s.filter_all,
            Self::ActiveCpu => s.filter_active_cpu,
            Self::Suspended => s.filter_suspended,
            Self::EcoMode => s.filter_eco_mode,
            Self::Elevated => s.filter_elevated,
        }
    }
}

/// Identity of a selected row anchored in place during live telemetry updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinnedTarget {
    Process(ProcessKey),
    Group(String),
}

/// Flattened virtualizable row rendered inside the process `uniform_list`.
#[derive(Debug, Clone)]
pub enum ProcessDisplayRow {
    /// Category divider (`Apps`, `Background processes`, `Windows processes`).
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
        expand_progress: f32,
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
        /// Smooth reveal progress `0.0..=1.0` for animated group expansion/collapse (`1.0` at rest).
        anim_progress: f32,
        /// Parent group key when rendered as an expanded child in Grouped view.
        parent_group: Option<String>,
    },
    /// Ghost row briefly highlighting a recently terminated process while it fades out.
    Exiting {
        proc: Box<ProcessInfo>,
        /// Remaining visibility fraction (`1.0` just exited -> `0.0` faded out).
        fade: f32,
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
    /// Optional set of PIDs matching a `:PORT` / `port:PORT` search query (resolved off-UI).
    pub port_match_pids: Option<&'a FxHashSet<u32>>,
    /// Compact quick filter applied across all process views.
    pub quick_filter: ProcessQuickFilter,
    /// Recently terminated process snapshots fading out `(snapshot, fade 0.0..=1.0)`.
    pub exiting_rows: &'a [(ProcessInfo, f32)],
    pub expanded_groups: &'a FxHashSet<String>,
    /// Active expand/collapse animation progress (`0.0..=1.0`) per group key.
    pub group_anim_progress: &'a FxHashMap<String, f32>,
    pub collapsed_tree_nodes: &'a FxHashSet<ProcessKey>,
    /// Whether to categorize into Apps / Background / Windows headers.
    pub group_by_type: bool,
    /// Exclude `System Idle Process (PID 0)` in Processes tab so CPU percentages sum to the header.
    pub exclude_idle_process: bool,
    /// Optional anchored selection `(target, row_index)` kept in place during live metric refreshes.
    pub pinned_anchor: Option<(&'a PinnedTarget, usize)>,
}

fn gpu_for(proc: &ProcessInfo, per_process_gpu: &FxHashMap<u32, f32>) -> f32 {
    let v = per_process_gpu.get(&proc.pid).copied().unwrap_or(0.0);
    if v.is_finite() {
        v.clamp(0.0, 100.0)
    } else {
        0.0
    }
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

fn compare_groups_by_col(
    a: &sys_core::process::ProcessGroup,
    gpu_a: f32,
    b: &sys_core::process::ProcessGroup,
    gpu_b: f32,
    sort_column: UiSortColumn,
    direction: SortDirection,
) -> Ordering {
    let ord = match sort_column {
        UiSortColumn::Gpu => gpu_a.total_cmp(&gpu_b),
        UiSortColumn::Core(col) => match col {
            ProcessSortColumn::Name | ProcessSortColumn::Pid | ProcessSortColumn::Status => a
                .display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase()),
            ProcessSortColumn::Cpu => a.total_cpu_percent.total_cmp(&b.total_cpu_percent),
            ProcessSortColumn::MemoryPrivate => a
                .total_memory_private_bytes
                .cmp(&b.total_memory_private_bytes),
            ProcessSortColumn::MemoryWorkingSet => a
                .total_memory_working_set_bytes
                .cmp(&b.total_memory_working_set_bytes),
            ProcessSortColumn::MemoryCommit => a
                .total_memory_commit_bytes
                .cmp(&b.total_memory_commit_bytes),
            ProcessSortColumn::DiskTotal => {
                a.total_disk_bytes_per_sec.cmp(&b.total_disk_bytes_per_sec)
            }
            ProcessSortColumn::Handles => a.total_handles.cmp(&b.total_handles),
            ProcessSortColumn::Threads => a.total_threads.cmp(&b.total_threads),
        },
    };
    match direction {
        SortDirection::Ascending => ord,
        SortDirection::Descending => ord.reverse(),
    }
    .then_with(|| a.group_key.cmp(&b.group_key))
}

/// Picks a stable "main process" representative for a multi-process group:
/// prefers a member whose parent is outside the group (root process), then visible window,
/// then earliest creation time, so clicking a group header always selects the true main process.
fn select_group_representative(processes: &[ProcessInfo], member_indices: &[usize]) -> usize {
    if member_indices.len() <= 1 {
        return member_indices.first().copied().unwrap_or(0);
    }
    let member_pids: FxHashSet<u32> = member_indices
        .iter()
        .filter_map(|&idx| processes.get(idx).map(|p| p.pid))
        .collect();

    *member_indices
        .iter()
        .min_by(|&&ia, &&ib| {
            let a = &processes[ia];
            let b = &processes[ib];
            let a_is_root = !member_pids.contains(&a.parent_pid);
            let b_is_root = !member_pids.contains(&b.parent_pid);
            b_is_root
                .cmp(&a_is_root)
                .then_with(|| b.has_visible_window.cmp(&a.has_visible_window))
                .then_with(|| a.create_time_100ns.cmp(&b.create_time_100ns))
                .then_with(|| a.pid.cmp(&b.pid))
        })
        .unwrap_or(&member_indices[0])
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

    roots
        .sort_by(|&a, &b| compare_by_gpu(&processes[a], &processes[b], per_process_gpu, direction));
    for list in &mut children {
        list.sort_by(|&a, &b| {
            compare_by_gpu(&processes[a], &processes[b], per_process_gpu, direction)
        });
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
/// sorting, grouping, animation progression, and pinned-selection anchoring.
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
        port_match_pids,
        quick_filter,
        exiting_rows,
        expanded_groups,
        group_anim_progress,
        collapsed_tree_nodes,
        group_by_type,
        exclude_idle_process,
        pinned_anchor,
    } = input;

    let unexcluded_total = if exclude_idle_process {
        processes.iter().filter(|p| p.pid != 0).count()
    } else {
        processes.len()
    };
    let row_matches_filter =
        |p: &ProcessInfo| (!exclude_idle_process || p.pid != 0) && quick_filter.matches(p);
    let filtered_total = if quick_filter.is_active() {
        processes.iter().filter(|p| row_matches_filter(p)).count()
    } else {
        unexcluded_total
    };
    let trimmed = search_query.trim();

    // Non-empty search query presents ranked fuzzy matches (or `:PORT` socket owners) directly.
    if !trimmed.is_empty() {
        let matches = searcher.search_with_ports(processes, trimmed, port_match_pids);
        let rows: Vec<ProcessDisplayRow> = matches
            .into_iter()
            .filter(|m| processes.get(m.index).is_some_and(row_matches_filter))
            .map(|m| ProcessDisplayRow::Process {
                index: m.index,
                depth: 0,
                has_children: false,
                expanded: false,
                search_field: Some(m.matched_field),
                anim_progress: 1.0,
                parent_group: None,
            })
            .collect();
        let matched_process_count = rows.len();
        return ProjectedProcessList {
            rows,
            matched_process_count,
            total_process_count: unexcluded_total,
        };
    }

    let mut rows = match view_mode {
        ProcessViewMode::Flat => {
            let mut indices = match sort_column {
                UiSortColumn::Core(col) => build_flat_view(processes, col, sort_direction),
                UiSortColumn::Gpu => {
                    let mut idx: Vec<usize> = (0..processes.len()).collect();
                    idx.sort_by(|&a, &b| {
                        compare_by_gpu(
                            &processes[a],
                            &processes[b],
                            per_process_gpu,
                            sort_direction,
                        )
                    });
                    idx
                }
            };
            if exclude_idle_process || quick_filter.is_active() {
                indices.retain(|&idx| row_matches_filter(&processes[idx]));
            }

            if group_by_type {
                let mut buckets: [Vec<usize>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                for idx in indices {
                    buckets[category_slot(processes[idx].category)].push(idx);
                }
                let cats = [
                    ProcessCategory::App,
                    ProcessCategory::Background,
                    ProcessCategory::Windows,
                ];
                let mut out = Vec::with_capacity(filtered_total + 3);
                for (slot, cat) in cats.into_iter().enumerate() {
                    let list = &buckets[slot];
                    if list.is_empty() {
                        continue;
                    }
                    out.push(ProcessDisplayRow::CategoryHeader {
                        category: cat,
                        group_count: list.len(),
                        process_count: list.len(),
                    });
                    for &index in list {
                        out.push(ProcessDisplayRow::Process {
                            index,
                            depth: 0,
                            has_children: false,
                            expanded: false,
                            search_field: None,
                            anim_progress: 1.0,
                            parent_group: None,
                        });
                    }
                }
                out
            } else {
                indices
                    .into_iter()
                    .map(|index| ProcessDisplayRow::Process {
                        index,
                        depth: 0,
                        has_children: false,
                        expanded: false,
                        search_field: None,
                        anim_progress: 1.0,
                        parent_group: None,
                    })
                    .collect()
            }
        }
        ProcessViewMode::Grouped => {
            let core_col = match sort_column {
                UiSortColumn::Core(col) => col,
                UiSortColumn::Gpu => ProcessSortColumn::Cpu,
            };
            let mut groups: Vec<_> = build_grouped_view(processes, core_col, sort_direction)
                .into_iter()
                .filter_map(|mut group| {
                    let before_len = group.member_indices.len();
                    if exclude_idle_process || quick_filter.is_active() {
                        group
                            .member_indices
                            .retain(|&idx| row_matches_filter(&processes[idx]));
                        if group.member_indices.is_empty() {
                            return None;
                        }
                        if quick_filter.is_active() && group.member_indices.len() != before_len {
                            group.total_cpu_percent = group
                                .member_indices
                                .iter()
                                .map(|&idx| processes[idx].cpu_percent)
                                .sum();
                            group.total_memory_private_bytes = group
                                .member_indices
                                .iter()
                                .map(|&idx| processes[idx].memory_private_bytes)
                                .sum();
                            group.total_disk_bytes_per_sec = group
                                .member_indices
                                .iter()
                                .map(|&idx| processes[idx].disk_total_bytes_per_sec())
                                .sum();
                            group.total_threads = group
                                .member_indices
                                .iter()
                                .map(|&idx| processes[idx].thread_count)
                                .sum();
                        }
                    }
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
                    Some((group, total_gpu))
                })
                .collect();

            if group_by_type {
                groups.sort_by(|(ga, gpu_a), (gb, gpu_b)| {
                    ga.category.cmp(&gb.category).then_with(|| {
                        compare_groups_by_col(ga, *gpu_a, gb, *gpu_b, sort_column, sort_direction)
                    })
                });
            } else {
                groups.sort_by(|(ga, gpu_a), (gb, gpu_b)| {
                    compare_groups_by_col(ga, *gpu_a, gb, *gpu_b, sort_column, sort_direction)
                });
            }

            let mut out = Vec::with_capacity(groups.len() + 16);

            let mut cat_counts: [(usize, usize); 3] = [(0, 0); 3];
            if group_by_type {
                for (g, _) in &groups {
                    let slot = category_slot(g.category);
                    cat_counts[slot].0 += 1;
                    cat_counts[slot].1 += g.member_indices.len();
                }
            }

            let mut last_category: Option<ProcessCategory> = None;
            for (group, total_gpu_percent) in groups {
                if group_by_type && last_category != Some(group.category) {
                    let (group_count, process_count) = cat_counts[category_slot(group.category)];
                    out.push(ProcessDisplayRow::CategoryHeader {
                        category: group.category,
                        group_count,
                        process_count,
                    });
                    last_category = Some(group.category);
                }

                if group.member_indices.len() == 1 {
                    out.push(ProcessDisplayRow::Process {
                        index: group.member_indices[0],
                        depth: 0,
                        has_children: false,
                        expanded: false,
                        search_field: None,
                        anim_progress: 1.0,
                        parent_group: None,
                    });
                } else {
                    let expanded = expanded_groups.contains(&group.group_key);
                    let anim_frac = group_anim_progress
                        .get(&group.group_key)
                        .copied()
                        .unwrap_or(if expanded { 1.0 } else { 0.0 })
                        .clamp(0.0, 1.0);
                    let representative_index =
                        select_group_representative(processes, &group.member_indices);
                    let group_key_for_kids = group.group_key.clone();
                    let member_count = group.member_indices.len();

                    out.push(ProcessDisplayRow::GroupHeader {
                        group_key: group.group_key,
                        display_name: group.display_name,
                        representative_index,
                        member_count,
                        expanded,
                        expand_progress: anim_frac,
                        total_cpu_percent: group.total_cpu_percent,
                        total_memory_private_bytes: group.total_memory_private_bytes,
                        total_disk_bytes_per_sec: group.total_disk_bytes_per_sec,
                        total_gpu_percent,
                        total_threads: group.total_threads,
                    });

                    if anim_frac > 0.01 {
                        // Progressive smooth reveal/fold during expand/collapse animations.
                        let visible_kids = if anim_frac >= 0.99 {
                            member_count
                        } else {
                            ((member_count as f32) * anim_frac).ceil().max(1.0) as usize
                        }
                        .min(member_count);

                        for (kid_pos, &idx) in
                            group.member_indices.iter().take(visible_kids).enumerate()
                        {
                            let stagger = (kid_pos as f32 / visible_kids.max(1) as f32) * 0.25;
                            let row_anim =
                                ((anim_frac - stagger) / (1.0 - stagger)).clamp(0.15, 1.0);
                            out.push(ProcessDisplayRow::Process {
                                index: idx,
                                depth: 1,
                                has_children: false,
                                expanded: false,
                                search_field: None,
                                anim_progress: if anim_frac >= 0.99 { 1.0 } else { row_anim },
                                parent_group: Some(group_key_for_kids.clone()),
                            });
                        }
                    }
                }
            }
            out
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

            // Preserve ancestor chain when a quick filter matches child processes in Tree view.
            let tree_keep: Option<Vec<bool>> = if quick_filter.is_active() {
                let mut keep: Vec<bool> = tree
                    .iter()
                    .map(|&(index, _, _)| row_matches_filter(&processes[index]))
                    .collect();
                let mut parent_pos: Vec<Option<usize>> = vec![None; tree.len()];
                let mut depth_stack: Vec<(usize, usize)> = Vec::new();
                for (pos, &(_, depth, _)) in tree.iter().enumerate() {
                    while let Some(&(_, d)) = depth_stack.last() {
                        if d >= depth {
                            depth_stack.pop();
                        } else {
                            break;
                        }
                    }
                    if depth > 0 {
                        parent_pos[pos] = depth_stack.last().map(|&(p, _)| p);
                    }
                    depth_stack.push((pos, depth));
                }
                for pos in (0..tree.len()).rev() {
                    if keep[pos]
                        && let Some(p) = parent_pos[pos]
                    {
                        keep[p] = true;
                    }
                }
                Some(keep)
            } else {
                None
            };

            let mut out = Vec::with_capacity(tree.len());
            let mut hidden_below_depth: Option<usize> = None;

            for (pos, (index, depth, child_count)) in tree.into_iter().enumerate() {
                let proc = &processes[index];
                if exclude_idle_process && proc.pid == 0 {
                    continue;
                }
                if tree_keep.as_ref().is_some_and(|keep| !keep[pos]) {
                    continue;
                }
                if let Some(cut_depth) = hidden_below_depth {
                    if depth > cut_depth {
                        continue;
                    }
                    hidden_below_depth = None;
                }

                let has_children = child_count > 0;
                let collapsed = has_children && collapsed_tree_nodes.contains(&proc.key());
                if collapsed {
                    hidden_below_depth = Some(depth);
                }

                out.push(ProcessDisplayRow::Process {
                    index,
                    depth,
                    has_children,
                    expanded: has_children && !collapsed,
                    search_field: None,
                    anim_progress: 1.0,
                    parent_group: None,
                });
            }
            out
        }
    };

    // Anchor the selected process / group at its visual slot across ALL view modes (Grouped, Flat,
    // AND Tree) so live metric fluctuations never make the highlighted row jump out from under the cursor.
    if let Some((target, anchor_idx)) = pinned_anchor {
        if view_mode == ProcessViewMode::Tree {
            anchor_selected_tree_row(&mut rows, processes, target, anchor_idx);
        } else {
            anchor_selected_row(&mut rows, processes, target, anchor_idx);
        }
    }

    for (exited_proc, fade) in exiting_rows {
        if *fade > 0.0 && row_matches_filter(exited_proc) {
            rows.push(ProcessDisplayRow::Exiting {
                proc: Box::new(exited_proc.clone()),
                fade: fade.clamp(0.0, 1.0),
            });
        }
    }

    ProjectedProcessList {
        rows,
        matched_process_count: filtered_total,
        total_process_count: unexcluded_total,
    }
}

/// Finds the current display row index of `target` inside `rows`.
#[must_use]
pub fn find_target_row_index(
    rows: &[ProcessDisplayRow],
    processes: &[ProcessInfo],
    target: &PinnedTarget,
) -> Option<usize> {
    rows.iter()
        .position(|row| match (target, row) {
            (PinnedTarget::Group(gk), ProcessDisplayRow::GroupHeader { group_key, .. }) => {
                group_key == gk
            }
            (PinnedTarget::Process(pk), ProcessDisplayRow::Process { index, .. }) => {
                processes.get(*index).is_some_and(|p| p.key() == *pk)
            }
            _ => false,
        })
        .or_else(|| {
            // Fallback: if a multi-process group shrank to 1 singleton Process (or a singleton grew
            // into a GroupHeader), still locate the matching row instead of losing the anchor!
            match target {
                PinnedTarget::Group(gk) => rows.iter().position(|row| match row {
                    ProcessDisplayRow::Process {
                        index,
                        parent_group: None,
                        ..
                    } => processes
                        .get(*index)
                        .is_some_and(|p| process_group_key(p) == *gk),
                    _ => false,
                }),
                PinnedTarget::Process(pk) => rows.iter().position(|row| match row {
                    ProcessDisplayRow::GroupHeader {
                        representative_index,
                        ..
                    } => processes
                        .get(*representative_index)
                        .is_some_and(|p| p.key() == *pk),
                    _ => false,
                }),
            }
        })
}

/// Anchors a selected node's contiguous subtree in `Tree` view within its sibling range
/// (same depth under the same parent) so live CPU changes never cause tree rows to jump.
fn anchor_selected_tree_row(
    rows: &mut Vec<ProcessDisplayRow>,
    processes: &[ProcessInfo],
    target: &PinnedTarget,
    anchor_idx: usize,
) {
    let Some(cur_idx) = find_target_row_index(rows, processes, target) else {
        return;
    };
    if cur_idx == anchor_idx {
        return;
    }
    let ProcessDisplayRow::Process {
        depth: sel_depth, ..
    } = rows[cur_idx]
    else {
        return;
    };

    // Contiguous subtree of `cur_idx`: `cur_idx` plus all following descendants (`depth > sel_depth`).
    let mut block_end = cur_idx + 1;
    while block_end < rows.len() {
        if matches!(rows[block_end], ProcessDisplayRow::Process { depth, .. } if depth > sel_depth)
        {
            block_end += 1;
        } else {
            break;
        }
    }

    // Sibling section bounded by nearest parent above/below (`depth < sel_depth`).
    let mut sec_start = cur_idx;
    while sec_start > 0 {
        if matches!(rows[sec_start - 1], ProcessDisplayRow::Process { depth, .. } if depth < sel_depth)
        {
            break;
        }
        sec_start -= 1;
    }
    let mut sec_end = block_end;
    while sec_end < rows.len() {
        if matches!(rows[sec_end], ProcessDisplayRow::Process { depth, .. } if depth < sel_depth) {
            break;
        }
        sec_end += 1;
    }

    let block_len = block_end - cur_idx;
    let remaining_in_sec = (sec_end - sec_start).saturating_sub(block_len);
    let clamped_target = anchor_idx.clamp(sec_start, sec_start + remaining_in_sec);
    if clamped_target == cur_idx {
        return;
    }

    let block: Vec<ProcessDisplayRow> = rows.drain(cur_idx..block_end).collect();
    // Snap `insert_at` to a valid sibling boundary (`depth == sel_depth`) so we never split another subtree!
    let mut insert_at = clamped_target.min(rows.len());
    while insert_at < rows.len()
        && matches!(rows[insert_at], ProcessDisplayRow::Process { depth, .. } if depth > sel_depth)
    {
        insert_at += 1;
    }
    rows.splice(insert_at..insert_at, block);
}

/// Relocates the block representing `target` back to `anchor_idx` within its valid section
/// (staying within its `CategoryHeader` bounds if categorized, and moving expanded group
/// children together as a single atomic unit — including moving the parent group when an
/// expanded child is selected so the child stays stationary even if the group re-sorts!).
fn anchor_selected_row(
    rows: &mut Vec<ProcessDisplayRow>,
    processes: &[ProcessInfo],
    target: &PinnedTarget,
    anchor_idx: usize,
) {
    let Some(mut cur_idx) = find_target_row_index(rows, processes, target) else {
        return;
    };
    if cur_idx == anchor_idx {
        return;
    }

    // If an expanded child row (`depth > 0`) is selected, first relocate its parent group block
    // so the parent + child land as close as possible to `anchor_idx`, then fine-tune the child
    // inside its sibling slice!
    if let ProcessDisplayRow::Process {
        depth,
        parent_group: Some(pg),
        ..
    } = &rows[cur_idx]
        && *depth > 0
    {
        let pg = pg.clone();
        // Locate the parent GroupHeader immediately above this child slice.
        let mut group_hdr_idx = cur_idx;
        while group_hdr_idx > 0 {
            group_hdr_idx -= 1;
            if matches!(
                &rows[group_hdr_idx],
                ProcessDisplayRow::GroupHeader { group_key, .. } if *group_key == pg
            ) {
                break;
            }
        }
        let child_offset_in_group = cur_idx.saturating_sub(group_hdr_idx);
        let desired_group_hdr_idx = anchor_idx.saturating_sub(child_offset_in_group);
        anchor_top_level_block(rows, group_hdr_idx, desired_group_hdr_idx);

        // Re-locate `cur_idx` after parent group relocation, then fine-tune within sibling children.
        let Some(new_cur) = find_target_row_index(rows, processes, target) else {
            return;
        };
        cur_idx = new_cur;
        let mut start = cur_idx;
        while start > 0 {
            if matches!(
                &rows[start - 1],
                ProcessDisplayRow::Process { parent_group: Some(p), .. } if *p == pg
            ) {
                start -= 1;
            } else {
                break;
            }
        }
        let mut end = cur_idx + 1;
        while end < rows.len() {
            if matches!(
                &rows[end],
                ProcessDisplayRow::Process { parent_group: Some(p), .. } if *p == pg
            ) {
                end += 1;
            } else {
                break;
            }
        }
        let target_idx = anchor_idx.clamp(start, end.saturating_sub(1));
        if target_idx != cur_idx {
            let item = rows.remove(cur_idx);
            rows.insert(target_idx, item);
        }
        return;
    }

    anchor_top_level_block(rows, cur_idx, anchor_idx);
}

fn anchor_top_level_block(rows: &mut Vec<ProcessDisplayRow>, cur_idx: usize, anchor_idx: usize) {
    if cur_idx >= rows.len() || cur_idx == anchor_idx {
        return;
    }
    // Determine the contiguous block to move (1 row for a standalone Process, or header + children for GroupHeader).
    let mut block_end = cur_idx + 1;
    if matches!(rows[cur_idx], ProcessDisplayRow::GroupHeader { .. }) {
        while block_end < rows.len() {
            if matches!(rows[block_end], ProcessDisplayRow::Process { depth, .. } if depth > 0) {
                block_end += 1;
            } else {
                break;
            }
        }
    }

    // Restrict target slot to the same CategoryHeader section (if categories exist).
    let mut sec_start = cur_idx;
    while sec_start > 0 {
        if matches!(
            rows[sec_start - 1],
            ProcessDisplayRow::CategoryHeader { .. }
        ) {
            break;
        }
        sec_start -= 1;
    }
    let mut sec_end = block_end;
    while sec_end < rows.len() {
        if matches!(rows[sec_end], ProcessDisplayRow::CategoryHeader { .. }) {
            break;
        }
        sec_end += 1;
    }

    let block_len = block_end - cur_idx;
    let remaining_in_sec = (sec_end - sec_start).saturating_sub(block_len);
    let clamped_target = anchor_idx.clamp(sec_start, sec_start + remaining_in_sec);
    if clamped_target == cur_idx {
        return;
    }

    // Remove the block, then snap `insert_at` to the nearest valid top-level boundary
    // so we never split another expanded group in half!
    let block: Vec<ProcessDisplayRow> = rows.drain(cur_idx..block_end).collect();
    let mut insert_at = clamped_target.min(rows.len());
    while insert_at < rows.len()
        && matches!(rows[insert_at], ProcessDisplayRow::Process { depth, .. } if depth > 0)
    {
        insert_at += 1;
    }
    rows.splice(insert_at..insert_at, block);
}

/// Projects only windowed apps for Windows Task Manager's compact "Less details" view.
#[must_use]
pub fn project_less_details_apps(processes: &[ProcessInfo]) -> Vec<usize> {
    let mut indices: Vec<usize> = processes
        .iter()
        .enumerate()
        .filter(|(_, p)| p.pid > 4 && p.category == ProcessCategory::App)
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|&a, &b| {
        processes[a]
            .display_name()
            .to_ascii_lowercase()
            .cmp(&processes[b].display_name().to_ascii_lowercase())
            .then_with(|| processes[a].pid.cmp(&processes[b].pid))
    });
    indices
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
}
