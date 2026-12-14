//! Pure, testable view-model projection turning `&[ProcessInfo]` into flat display rows
//! for Grouped, Flat, PPID-Tree, Less-Details, and Fuzzy-Search views — with optional
//! `group_by_type`, `exclude_idle_process`, smooth group expand/collapse progression,
//! and `keep_selected_in_place` row anchoring.

mod anchoring;
mod projection;
#[cfg(test)]
mod tests;

pub use anchoring::find_target_row_index;
pub use projection::{project_less_details_apps, project_process_rows};

use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::process::{
    ProcessCategory, ProcessInfo, ProcessKey, ProcessSortColumn, ProcessStatus, SearchMatchField,
    SortDirection,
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
