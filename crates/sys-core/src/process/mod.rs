//! Process collection, asynchronous metadata caching, views, fuzzy search, and control actions.

pub mod actions;
pub mod collector;
pub mod metadata;
pub mod search;
pub mod types;
pub mod view;

pub use actions::{
    KillTreeReport, get_affinity, get_efficiency_mode, get_priority, is_windows_explorer,
    kill_process, kill_process_tree, open_file_location, parse_shell_command_exe, restart_explorer,
    resume_process, run_new_task, set_affinity, set_current_process_windows_topmost,
    set_efficiency_mode, set_priority, split_command_line, suspend_process,
};
pub use collector::{ProcessCollector, reconcile_process_cpu_with_system};
pub use metadata::{
    ProcessMetadataCache, extract_small_icon_rgba, query_process_exe_path, query_process_username,
    query_version_info,
};
pub use search::{ProcessSearchMatch, ProcessSearcher, SearchMatchField};
pub use types::{
    IconImage, ProcessAffinity, ProcessCategory, ProcessInfo, ProcessKey, ProcessMetadata,
    ProcessPriority, ProcessStatus,
};
pub use view::{
    ProcessGroup, ProcessSortColumn, ProcessTreeRow, SortDirection, build_flat_view,
    build_grouped_view, build_tree_view, process_group_key,
};
