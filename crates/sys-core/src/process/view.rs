//! Flat, Grouped, and creation-time-safe PPID Tree process views.

use std::cmp::Ordering;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::process::types::{ProcessCategory, ProcessInfo, ProcessStatus};

/// Columns supported for sorting process lists and groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProcessSortColumn {
    Name,
    Pid,
    Cpu,
    MemoryPrivate,
    MemoryWorkingSet,
    MemoryCommit,
    DiskTotal,
    Handles,
    Threads,
    Status,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// Aggregated group of processes sharing an executable image (like Windows Task Manager).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessGroup {
    pub group_key: String,
    pub display_name: String,
    pub category: ProcessCategory,
    /// Indices into the source `&[ProcessInfo]` slice.
    pub member_indices: Vec<usize>,
    pub total_cpu_percent: f32,
    pub total_memory_private_bytes: u64,
    pub total_memory_working_set_bytes: u64,
    pub total_memory_commit_bytes: u64,
    pub total_disk_bytes_per_sec: u64,
    pub total_handles: u32,
    pub total_threads: u32,
}

/// Flattened row of a parent-child process tree suitable for virtualized UI tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessTreeRow {
    /// Index into the source `&[ProcessInfo]` slice.
    pub index: usize,
    /// Nesting depth (`0` for root processes).
    pub depth: usize,
    /// Number of direct children under this node.
    pub child_count: usize,
}

/// Returns indices into `processes` sorted by `(column, direction)` (Flat View).
#[must_use]
pub fn build_flat_view(
    processes: &[ProcessInfo],
    column: ProcessSortColumn,
    direction: SortDirection,
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..processes.len()).collect();
    indices.sort_by(|&a, &b| compare_processes(&processes[a], &processes[b], column, direction));
    indices
}

/// Computes the canonical group key used by [`build_grouped_view`] (lowercase full executable path
/// when metadata resolved, falling back to lowercase process image name).
#[must_use]
pub fn process_group_key(proc: &ProcessInfo) -> String {
    proc.metadata
        .as_deref()
        .and_then(|m| m.exe_path.as_deref())
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| proc.name.to_ascii_lowercase())
}

/// Builds Task Manager–style grouped rows aggregated by executable path (or lowercase image name).
#[must_use]
pub fn build_grouped_view(
    processes: &[ProcessInfo],
    column: ProcessSortColumn,
    direction: SortDirection,
) -> Vec<ProcessGroup> {
    let mut map: FxHashMap<String, usize> = FxHashMap::default();
    let mut groups: Vec<ProcessGroup> = Vec::new();

    for (idx, proc) in processes.iter().enumerate() {
        let key = process_group_key(proc);

        if let Some(&g_idx) = map.get(&key) {
            let group = &mut groups[g_idx];
            group.member_indices.push(idx);
            group.total_cpu_percent += proc.cpu_percent;
            group.total_memory_private_bytes = group
                .total_memory_private_bytes
                .saturating_add(proc.memory_private_bytes);
            group.total_memory_working_set_bytes = group
                .total_memory_working_set_bytes
                .saturating_add(proc.memory_working_set_bytes);
            group.total_memory_commit_bytes = group
                .total_memory_commit_bytes
                .saturating_add(proc.memory_commit_bytes);
            group.total_disk_bytes_per_sec = group
                .total_disk_bytes_per_sec
                .saturating_add(proc.disk_total_bytes_per_sec());
            group.total_handles = group.total_handles.saturating_add(proc.handle_count);
            group.total_threads = group.total_threads.saturating_add(proc.thread_count);
            // Promote category if any child owns a visible top-level window.
            if proc.category < group.category {
                group.category = proc.category;
            }
        } else {
            let g_idx = groups.len();
            map.insert(key.clone(), g_idx);
            groups.push(ProcessGroup {
                group_key: key,
                display_name: proc.display_name().to_string(),
                category: proc.category,
                member_indices: vec![idx],
                total_cpu_percent: proc.cpu_percent,
                total_memory_private_bytes: proc.memory_private_bytes,
                total_memory_working_set_bytes: proc.memory_working_set_bytes,
                total_memory_commit_bytes: proc.memory_commit_bytes,
                total_disk_bytes_per_sec: proc.disk_total_bytes_per_sec(),
                total_handles: proc.handle_count,
                total_threads: proc.thread_count,
            });
        }
    }

    for group in &mut groups {
        group
            .member_indices
            .sort_by(|&a, &b| compare_processes(&processes[a], &processes[b], column, direction));
    }

    groups.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| compare_groups(a, b, column, direction))
    });

    groups
}

/// Builds a creation-time-verified PPID tree flattened in DFS preorder for virtualized rendering.
///
/// Only links `child -> parent` when `parent.pid != child.pid` AND
/// `parent.create_time_100ns <= child.create_time_100ns`, preventing false parenting
/// or cycles caused by Windows PID reuse after a parent exits.
#[must_use]
pub fn build_tree_view(
    processes: &[ProcessInfo],
    column: ProcessSortColumn,
    direction: SortDirection,
) -> Vec<ProcessTreeRow> {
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
                // Creation time guard prevents PID-reuse cycles.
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

    // Sort roots and every sibling list by the requested sort order.
    roots.sort_by(|&a, &b| compare_processes(&processes[a], &processes[b], column, direction));
    for list in &mut children {
        list.sort_by(|&a, &b| compare_processes(&processes[a], &processes[b], column, direction));
    }

    let mut rows = Vec::with_capacity(processes.len());
    let mut visited = FxHashSet::with_capacity_and_hasher(processes.len(), Default::default());

    // Explicit iterative stack avoids stack overflow on arbitrarily deep process trees.
    for &root in &roots {
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some((idx, depth)) = stack.pop() {
            if !visited.insert(idx) {
                continue;
            }
            let kids = &children[idx];
            rows.push(ProcessTreeRow {
                index: idx,
                depth,
                child_count: kids.len(),
            });
            for &kid in kids.iter().rev() {
                stack.push((kid, depth + 1));
            }
        }
    }

    // Safety net: emit any unvisited node (e.g. equal create_time_100ns cycle) as root.
    if visited.len() < processes.len() {
        for (idx, kids) in children.iter().enumerate() {
            if visited.insert(idx) {
                rows.push(ProcessTreeRow {
                    index: idx,
                    depth: 0,
                    child_count: kids.len(),
                });
            }
        }
    }

    rows
}

fn compare_processes(
    a: &ProcessInfo,
    b: &ProcessInfo,
    column: ProcessSortColumn,
    direction: SortDirection,
) -> Ordering {
    let ord = match column {
        ProcessSortColumn::Name => a
            .name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase()),
        ProcessSortColumn::Pid => a.pid.cmp(&b.pid),
        ProcessSortColumn::Cpu => a.cpu_percent.total_cmp(&b.cpu_percent),
        ProcessSortColumn::MemoryPrivate => a.memory_private_bytes.cmp(&b.memory_private_bytes),
        ProcessSortColumn::MemoryWorkingSet => {
            a.memory_working_set_bytes.cmp(&b.memory_working_set_bytes)
        }
        ProcessSortColumn::MemoryCommit => a.memory_commit_bytes.cmp(&b.memory_commit_bytes),
        ProcessSortColumn::DiskTotal => a
            .disk_total_bytes_per_sec()
            .cmp(&b.disk_total_bytes_per_sec()),
        ProcessSortColumn::Handles => a.handle_count.cmp(&b.handle_count),
        ProcessSortColumn::Threads => a.thread_count.cmp(&b.thread_count),
        ProcessSortColumn::Status => status_rank(a.status).cmp(&status_rank(b.status)),
    };
    let ordered = match direction {
        SortDirection::Ascending => ord,
        SortDirection::Descending => ord.reverse(),
    };
    ordered.then_with(|| a.pid.cmp(&b.pid))
}

fn compare_groups(
    a: &ProcessGroup,
    b: &ProcessGroup,
    column: ProcessSortColumn,
    direction: SortDirection,
) -> Ordering {
    let ord = match column {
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
        ProcessSortColumn::DiskTotal => a.total_disk_bytes_per_sec.cmp(&b.total_disk_bytes_per_sec),
        ProcessSortColumn::Handles => a.total_handles.cmp(&b.total_handles),
        ProcessSortColumn::Threads => a.total_threads.cmp(&b.total_threads),
    };
    match direction {
        SortDirection::Ascending => ord,
        SortDirection::Descending => ord.reverse(),
    }
    .then_with(|| a.group_key.cmp(&b.group_key))
}

const fn status_rank(status: ProcessStatus) -> u8 {
    match status {
        ProcessStatus::Running => 0,
        ProcessStatus::EfficiencyMode => 1,
        ProcessStatus::Suspended => 2,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn mock_proc(pid: u32, ppid: u32, create: i64, name: &str, cpu: f32, mem: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: ppid,
            create_time_100ns: create,
            session_id: 1,
            name: Arc::from(name),
            cpu_percent: cpu,
            cpu_time_100ns: 0,
            memory_private_bytes: mem,
            memory_working_set_bytes: mem,
            memory_peak_working_set_bytes: mem,
            memory_commit_bytes: mem,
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
            has_visible_window: false,
            category: ProcessCategory::Background,
            username: None,
            is_elevated: None,
            metadata: None,
        }
    }

    #[test]
    fn tree_view_guards_against_pid_reuse_and_preserves_hierarchy() {
        let procs = vec![
            mock_proc(100, 0, 10, "explorer.exe", 1.0, 100),
            mock_proc(200, 100, 20, "chrome.exe", 5.0, 200),
            mock_proc(300, 200, 30, "chrome.exe", 2.0, 50),
            // Simulated PID reuse: PID 500 claims parent 600, but 600 was created AFTER 500!
            mock_proc(500, 600, 15, "orphan.exe", 0.5, 40),
            mock_proc(600, 500, 99, "reused.exe", 0.5, 40),
        ];

        let rows = build_tree_view(&procs, ProcessSortColumn::Pid, SortDirection::Ascending);
        assert_eq!(rows.len(), 5);

        let depth_of = |pid: u32| {
            rows.iter()
                .find(|r| procs[r.index].pid == pid)
                .unwrap()
                .depth
        };
        assert_eq!(depth_of(100), 0);
        assert_eq!(depth_of(200), 1);
        assert_eq!(depth_of(300), 2);
        // PID 500 must be a root (not child of younger 600), while 600 validly parents under 500.
        assert_eq!(depth_of(500), 0);
        assert_eq!(depth_of(600), 1);
    }

    #[test]
    fn grouped_view_aggregates_metrics_by_image() {
        let procs = vec![
            mock_proc(10, 1, 1, "chrome.exe", 4.0, 1000),
            mock_proc(11, 10, 2, "chrome.exe", 6.0, 2000),
            mock_proc(20, 1, 3, "notepad.exe", 1.0, 500),
        ];
        let groups = build_grouped_view(&procs, ProcessSortColumn::Cpu, SortDirection::Descending);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].group_key, "chrome.exe");
        assert_eq!(groups[0].member_indices.len(), 2);
        assert!((groups[0].total_cpu_percent - 10.0).abs() < 0.01);
        assert_eq!(groups[0].total_memory_private_bytes, 3000);
    }
}
