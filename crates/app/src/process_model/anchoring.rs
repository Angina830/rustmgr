use sys_core::process::{ProcessInfo, process_group_key};

use super::*;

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
pub(super) fn anchor_selected_tree_row(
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
pub(super) fn anchor_selected_row(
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

pub(super) fn anchor_top_level_block(
    rows: &mut Vec<ProcessDisplayRow>,
    cur_idx: usize,
    anchor_idx: usize,
) {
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
