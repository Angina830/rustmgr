use std::cmp::Ordering;

use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{
    ProcessCategory, ProcessInfo, ProcessSearcher, ProcessSortColumn, SortDirection,
    build_flat_view, build_grouped_view, build_tree_view,
};

use super::anchoring::{anchor_selected_row, anchor_selected_tree_row};
use super::*;

pub(super) fn gpu_for(proc: &ProcessInfo, per_process_gpu: &FxHashMap<u32, f32>) -> f32 {
    let v = per_process_gpu.get(&proc.pid).copied().unwrap_or(0.0);
    if v.is_finite() {
        v.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

pub(super) fn compare_by_gpu(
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

pub(super) fn compare_groups_by_col(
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
pub(super) fn select_group_representative(
    processes: &[ProcessInfo],
    member_indices: &[usize],
) -> usize {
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

pub(super) fn build_tree_rows_by_gpu(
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

pub(super) const fn category_slot(category: ProcessCategory) -> usize {
    match category {
        ProcessCategory::App => 0,
        ProcessCategory::Background => 1,
        ProcessCategory::Windows => 2,
    }
}
