//! Root GPUI application view wiring `sys-core` telemetry, process/service/startup
//! management, single-instance activation IPC, `gpui-component` theming/dialogs/notifications,
//! continuous smooth chart scrolling, motion animations (sidebar, inspector, group expand,
//! smooth wheel scrolling, tab transitions), resizable columns, and native Windows caption controls.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    IntoElement, KeyBinding, ModifiersChangedEvent, MouseButton, MouseMoveEvent, Render,
    ScrollDelta, ScrollHandle, ScrollStrategy, ScrollWheelEvent, SharedString, Subscription,
    UniformListScrollHandle, Window, WindowBounds, actions, div, point, prelude::*, px,
};
use gpui_component::animation::cubic_bezier;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::{Notification, NotificationType};
use gpui_component::{Icon, Root, Sizable as _, WindowExt as _, h_flex, v_flex};
use rustc_hash::{FxHashMap, FxHashSet};
use sys_core::failover::launch_native_taskmgr;
use sys_core::ifeo::{
    IFEO_LAUNCHED_FLAG, IfeoStatus, NATIVE_TASKMGR_FLAG, disable_ifeo, enable_ifeo,
    is_ifeo_invocation, query_ifeo_status, strip_ifeo_args,
};
use sys_core::inspector::{
    DumpKind, FileLockerInfo, HandleScanResult, MemoryMapResult, ModuleInfo, PebInfo,
    SignatureStatus, SocketEntry, ThreadCpuSample, ThreadInfo, TokenInfo, default_dump_path,
    enumerate_process_handles, enumerate_process_modules, enumerate_process_sockets,
    enumerate_process_threads, find_file_lockers, find_sockets_by_port, global_signature_cache,
    inspect_memory_map, inspect_peb, inspect_token, parse_port_query, resume_thread,
    suspend_thread, terminate_thread, write_process_minidump,
};
use sys_core::poller::{PollerConfig, TelemetryPoller};
use sys_core::process::metadata::{get_or_request_icon_for_path, set_icon_ready_callback};
use sys_core::process::{
    ProcessInfo, ProcessKey, ProcessPriority, ProcessSearcher, ProcessSortColumn, SortDirection,
    compute_file_sha256, get_affinity, get_priority, google_process_search_url,
    is_windows_explorer, kill_process, kill_process_tree, open_file_location, open_file_properties,
    open_url_in_browser, process_group_key, restart_explorer, restart_process, resume_process,
    run_new_task, set_affinity, set_current_process_windows_topmost, set_efficiency_mode,
    set_priority, suspend_process, virustotal_file_url,
};
use sys_core::service_ipc::{
    self, ServiceClient, ServiceInfo as HelperServiceInfo, ServiceState as HelperServiceState,
};
use sys_core::services::{
    ServiceInfo, enumerate_services, restart_service, start_service, stop_service,
};
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard};
use sys_core::snapshot::SystemSnapshot;
use sys_core::startup::{
    StartupEntry, StartupSource, enumerate_startup_entries, set_startup_enabled,
};
use sys_core::win32::privilege::{
    ElevationOutcome, hide_current_process_main_window, is_current_process_main_window_iconic,
    relaunch_current_exe_elevated, restore_current_process_main_window,
};
use sys_core::win32::tray::{TrayController, TrayEvent, TrayMenuLabels};

use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::export::{
    ExportFormat, export_processes_csv, export_processes_json, export_services_csv,
    export_services_json, suggested_export_filename,
};
use crate::format::{format_bytes, format_count, format_percent_int, format_uptime};
use crate::i18n::{Language, priority_label_i18n, status_label_i18n, tr};
use crate::icons::IconCache;
use crate::process_model::{
    PinnedTarget, ProcessDisplayRow, ProcessProjectionInput, ProcessQuickFilter, ProcessViewMode,
    ProjectedProcessList, UiSortColumn, find_target_row_index, project_process_rows,
};
use crate::theme::{
    AppPreferences, ColorMode, ProcessColumnVisibility, ProcessColumnWidths, SavedWindowGeometry,
    ThemePalette, ThemeStyle,
};
use crate::views;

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
        KeyBinding::new("ctrl-shift-t", CycleThemeStyle, ctx),
        KeyBinding::new("ctrl-shift-d", ToggleColorMode, ctx),
        KeyBinding::new("ctrl-n", RunNewTaskAction, ctx),
        KeyBinding::new("ctrl-shift-l", OpenFileLockFinder, ctx),
        KeyBinding::new("ctrl-t", ToggleAlwaysOnTop, ctx),
        KeyBinding::new("ctrl-shift-m", OpenNativeTaskMgr, ctx),
        KeyBinding::new("ctrl-shift-u", RestartAsAdmin, ctx),
    ]);
}

/// CLI flag instructing the newly launched elevated process to wait for the departing
/// non-elevated instance to release the single-instance lock before claiming primary ownership.
pub const ELEVATED_HANDOFF_ARG: &str = "--elevated-handoff";
/// CLI flag disabling the Shift-held emergency bypass (used during programmatic relaunches).
pub const NO_SHIFT_BYPASS_ARG: &str = "--no-shift-bypass";
/// CLI flag allowing multiple concurrent instances.
pub const ALLOW_MULTIPLE_ARG: &str = "--allow-multiple";
/// CLI flag immediately opening native Windows Task Manager.
pub const NATIVE_TASKMGR_ARG: &str = NATIVE_TASKMGR_FLAG;
/// Headless elevated CLI trampoline flag enabling reversible IFEO replacement.
pub const ENABLE_IFEO_ARG: &str = "--enable-ifeo";
/// Headless elevated CLI trampoline flag disabling IFEO replacement.
pub const DISABLE_IFEO_ARG: &str = "--disable-ifeo";
/// Modifier flag paired with [`DISABLE_IFEO_ARG`] to clear even a third-party IFEO debugger.
pub const FORCE_ARG: &str = "--force";
/// Headless elevated CLI trampoline flag installing and starting `rustmgr-svc`.
pub const INSTALL_SERVICE_ARG: &str = "--install-service";
/// Headless elevated CLI trampoline flag starting `rustmgr-svc`.
pub const START_SERVICE_ARG: &str = "--start-service";
/// Headless elevated CLI trampoline flag stopping `rustmgr-svc`.
pub const STOP_SERVICE_ARG: &str = "--stop-service";
/// Headless elevated CLI trampoline flag uninstalling `rustmgr-svc`.
pub const UNINSTALL_SERVICE_ARG: &str = "--uninstall-service";

/// Headless elevated CLI trampoline command executed immediately before single-instance
/// mutex acquisition or GPUI startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessCommand {
    EnableIfeo,
    DisableIfeo { force: bool },
    InstallService,
    StartService,
    StopService,
    UninstallService,
}

/// Optional `rustmgr-svc` helper service management operation triggered from Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperServiceOp {
    InstallAndStart,
    Start,
    Stop,
    Uninstall,
}

/// Primary sidebar navigation section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ActiveTab {
    #[default]
    Processes,
    Performance,
    AppHistory,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}

impl ActiveTab {
    /// Canonical lowercase CLI slug used with `--tab=<slug>`.
    #[must_use]
    pub const fn cli_slug(self) -> &'static str {
        match self {
            Self::Processes => "processes",
            Self::Performance => "performance",
            Self::AppHistory => "history",
            Self::Startup => "startup",
            Self::Users => "users",
            Self::Details => "details",
            Self::Services => "services",
            Self::Settings => "settings",
        }
    }

    /// Parses a tab slug (`"processes"`, `"performance"`, etc.) into [`ActiveTab`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::parse_slug(slug)
    }

    fn parse_slug(slug: &str) -> Option<Self> {
        match slug.to_ascii_lowercase().as_str() {
            "processes" => Some(Self::Processes),
            "performance" => Some(Self::Performance),
            "history" | "app-history" | "apphistory" => Some(Self::AppHistory),
            "startup" => Some(Self::Startup),
            "users" => Some(Self::Users),
            "details" => Some(Self::Details),
            "services" => Some(Self::Services),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    /// Parses an explicit `--tab=<slug>`, `--tab <slug>`, or standalone legacy tab flag
    /// (such as `--performance` or `/services`) from CLI / IPC arguments without misclassifying
    /// arbitrary file paths (for example IFEO paths containing `C:\Users\...`).
    #[must_use]
    pub fn from_cli_args(args: &[String]) -> Option<Self> {
        let cleaned = strip_ifeo_args(args);
        let mut idx = 0;
        while idx < cleaned.len() {
            let arg = &cleaned[idx];
            let lower = arg.to_ascii_lowercase();
            if let Some(slug) = lower
                .strip_prefix("--tab=")
                .or_else(|| lower.strip_prefix("/tab="))
            {
                if let Some(tab) = Self::parse_slug(slug) {
                    return Some(tab);
                }
            } else if matches!(lower.as_str(), "--tab" | "/tab")
                && let Some(next) = cleaned.get(idx + 1)
                && let Some(tab) = Self::parse_slug(next)
            {
                return Some(tab);
            }
            idx += 1;
        }

        for arg in &cleaned {
            let lower = arg.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                ELEVATED_HANDOFF_ARG
                    | NO_SHIFT_BYPASS_ARG
                    | ALLOW_MULTIPLE_ARG
                    | NATIVE_TASKMGR_ARG
                    | IFEO_LAUNCHED_FLAG
                    | ENABLE_IFEO_ARG
                    | DISABLE_IFEO_ARG
                    | FORCE_ARG
                    | INSTALL_SERVICE_ARG
                    | START_SERVICE_ARG
                    | STOP_SERVICE_ARG
                    | UNINSTALL_SERVICE_ARG
            ) {
                continue;
            }
            // Never mistake file paths (e.g. IFEO `C:\Users\alice\taskmgr.exe` or `/users/a`)
            // for standalone tab flags.
            if arg.contains('\\') || arg.contains(':') || arg.matches('/').count() > 1 {
                continue;
            }
            let token = arg.trim_start_matches(['-', '/']);
            if let Some(tab) = Self::parse_slug(token) {
                return Some(tab);
            }
        }
        None
    }
}

/// Parsed CLI launch flags controlling startup behavior, IFEO interception, headless
/// elevated trampolines, and UAC handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    pub initial_tab: ActiveTab,
    pub explicit_tab: bool,
    pub native_taskmgr: bool,
    pub no_shift_bypass: bool,
    pub allow_multiple: bool,
    pub elevated_handoff: bool,
    pub ifeo_launched: bool,
    pub headless: Option<HeadlessCommand>,
    pub cleaned_args: Vec<String>,
}

impl LaunchOptions {
    /// Parses raw CLI arguments (including Windows IFEO-injected `taskmgr.exe` tokens) and
    /// environment overrides into structured [`LaunchOptions`].
    #[must_use]
    pub fn from_args(args: &[String], env_allow_multiple: bool) -> Self {
        let ifeo_launched = is_ifeo_invocation(args);
        let cleaned_args = strip_ifeo_args(args);
        let has_flag = |flag: &str| cleaned_args.iter().any(|a| a.eq_ignore_ascii_case(flag));

        let headless = if has_flag(ENABLE_IFEO_ARG) {
            Some(HeadlessCommand::EnableIfeo)
        } else if has_flag(DISABLE_IFEO_ARG) {
            Some(HeadlessCommand::DisableIfeo {
                force: has_flag(FORCE_ARG),
            })
        } else if has_flag(INSTALL_SERVICE_ARG) {
            Some(HeadlessCommand::InstallService)
        } else if has_flag(START_SERVICE_ARG) {
            Some(HeadlessCommand::StartService)
        } else if has_flag(STOP_SERVICE_ARG) {
            Some(HeadlessCommand::StopService)
        } else if has_flag(UNINSTALL_SERVICE_ARG) {
            Some(HeadlessCommand::UninstallService)
        } else {
            None
        };

        let parsed_tab = ActiveTab::from_cli_args(&cleaned_args);
        Self {
            initial_tab: parsed_tab.unwrap_or(ActiveTab::Processes),
            explicit_tab: parsed_tab.is_some(),
            native_taskmgr: has_flag(NATIVE_TASKMGR_ARG),
            no_shift_bypass: has_flag(NO_SHIFT_BYPASS_ARG),
            allow_multiple: env_allow_multiple || has_flag(ALLOW_MULTIPLE_ARG),
            elevated_handoff: has_flag(ELEVATED_HANDOFF_ARG),
            ifeo_launched,
            headless,
            cleaned_args,
        }
    }
}

/// Builds the CLI arguments passed to the elevated replacement instance during a UAC relaunch.
#[must_use]
pub fn build_elevation_relaunch_args(active_tab: ActiveTab, allow_multiple: bool) -> Vec<String> {
    let mut args = vec![
        ELEVATED_HANDOFF_ARG.to_string(),
        NO_SHIFT_BYPASS_ARG.to_string(),
        format!("--tab={}", active_tab.cli_slug()),
    ];
    if allow_multiple {
        args.push(ALLOW_MULTIPLE_ARG.to_string());
    }
    args
}

/// Builds the localized OS window title reflecting whether `rustmgr` is running elevated.
#[must_use]
pub fn window_title_for_elevation(elevated: bool, lang: Language) -> String {
    if elevated {
        format!("rustmgr ({})", tr(lang).settings_uac_elevated_badge)
    } else {
        "rustmgr".to_string()
    }
}

/// Selected subsystem or individual device inside the Performance dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum PerfResource {
    #[default]
    Cpu,
    Memory,
    Disk(String),
    Network(u64),
    Gpu(usize),
}

impl PerfResource {
    /// Stable numeric key for GPUI element & animation IDs.
    #[must_use]
    pub fn anim_key(&self) -> u64 {
        match self {
            Self::Cpu => 1,
            Self::Memory => 2,
            Self::Disk(name) => {
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for &b in name.as_bytes() {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x0100_0000_01b3);
                }
                0x1000_0000_0000_0000 | (h & 0x0FFF_FFFF_FFFF_FFFF)
            }
            Self::Network(luid) => 0x2000_0000_0000_0000 | (*luid & 0x0FFF_FFFF_FFFF_FFFF),
            Self::Gpu(idx) => 0x3000_0000_0000_0000 | (*idx as u64),
        }
    }
}

/// Display mode for the CPU graph in the Performance view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CpuChartView {
    #[default]
    Overall,
    PerCore,
}

/// Interactively resizable column identifier in the Processes table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizableColumn {
    Name,
    Pid,
    Status,
    Cpu,
    Memory,
    Disk,
    Gpu,
    Threads,
}

/// Active Settings group filter tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsCategory {
    #[default]
    All,
    Appearance,
    Processes,
    Telemetry,
    System,
    Shortcuts,
}

/// Sortable column in the App History tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AppHistorySort {
    Name,
    #[default]
    CpuTime,
    DiskRead,
    DiskWrite,
    PeakMemory,
}

/// Sortable column in the Details tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DetailsSort {
    Name,
    Pid,
    Status,
    User,
    #[default]
    Cpu,
    PrivateMem,
    WorkingSet,
    Threads,
    Handles,
    Priority,
}

/// State filter for the Services tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ServiceFilter {
    #[default]
    All,
    Running,
    Stopped,
}

/// Shared mutable entity state for the native `Dialog` CPU Affinity editor.
#[derive(Debug, Clone)]
pub struct AffinityEditorState {
    pub pid: u32,
    pub process_name: String,
    pub system_mask: usize,
    pub selected_mask: usize,
}

/// Active tab inside the right-hand Deep Process Inspector drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InspectorTab {
    #[default]
    Overview,
    Threads,
    Modules,
    Network,
    Handles,
    Memory,
}

/// Object type filter chips inside the Inspector Handles tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HandleTypeFilter {
    #[default]
    All,
    File,
    Key,
    Sync,
    Other,
}

/// Region category filter chips inside the Inspector Memory Map tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MemoryRegionFilter {
    #[default]
    All,
    /// Suspicious `RWX` or unbacked executable pages.
    Alerts,
    Image,
    Private,
    Mapped,
}

/// Asynchronous loading state for each section of the Deep Process Inspector.
#[derive(Debug, Clone, Default)]
pub enum LoadState<T> {
    #[default]
    Idle,
    Loading,
    Loaded(T),
    AccessDenied,
    Error(String),
}

/// Off-UI deep inspection state for the currently selected process.
#[derive(Debug, Default)]
pub struct InspectorState {
    pub active_tab: InspectorTab,
    pub target_key: Option<ProcessKey>,
    pub overview_gen: u64,
    pub threads_gen: u64,
    pub modules_gen: u64,
    pub sockets_gen: u64,
    pub handles_gen: u64,
    pub memory_gen: u64,
    pub peb: LoadState<PebInfo>,
    pub token: LoadState<TokenInfo>,
    pub threads: LoadState<Vec<ThreadInfo>>,
    pub prev_thread_sample: Option<ThreadCpuSample>,
    pub modules: LoadState<Vec<ModuleInfo>>,
    pub modules_sig_verifying: bool,
    pub sockets: LoadState<Vec<SocketEntry>>,
    pub handles: LoadState<HandleScanResult>,
    pub handle_filter: HandleTypeFilter,
    pub memory_map: LoadState<MemoryMapResult>,
    pub memory_filter: MemoryRegionFilter,
    pub env_expanded: bool,
    pub privs_expanded: bool,
}

impl InspectorState {
    /// Resets per-process payload data for a newly selected process while preserving the
    /// user's chosen inspector tab and filter chips, invalidating all in-flight per-tab loads.
    pub fn reset_for_target(&mut self, key: Option<ProcessKey>) {
        self.overview_gen = self.overview_gen.wrapping_add(1);
        self.threads_gen = self.threads_gen.wrapping_add(1);
        self.modules_gen = self.modules_gen.wrapping_add(1);
        self.sockets_gen = self.sockets_gen.wrapping_add(1);
        self.handles_gen = self.handles_gen.wrapping_add(1);
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.target_key = key;
        self.peb = LoadState::Idle;
        self.token = LoadState::Idle;
        self.threads = LoadState::Idle;
        self.prev_thread_sample = None;
        self.modules = LoadState::Idle;
        self.modules_sig_verifying = false;
        self.sockets = LoadState::Idle;
        self.handles = LoadState::Idle;
        self.memory_map = LoadState::Idle;
        self.env_expanded = false;
        self.privs_expanded = false;
    }

    /// Releases heavy per-tab payloads (`threads`, `modules`, `sockets`, `handles`, `memory_map`)
    /// back to `LoadState::Idle` and invalidates in-flight background requests so closing the
    /// inspector promptly frees memory instead of pinning large lists in RAM.
    pub fn release_heavy_payloads(&mut self) {
        self.threads_gen = self.threads_gen.wrapping_add(1);
        self.modules_gen = self.modules_gen.wrapping_add(1);
        self.sockets_gen = self.sockets_gen.wrapping_add(1);
        self.handles_gen = self.handles_gen.wrapping_add(1);
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.threads = LoadState::Idle;
        self.prev_thread_sample = None;
        self.modules = LoadState::Idle;
        self.modules_sig_verifying = false;
        self.sockets = LoadState::Idle;
        self.handles = LoadState::Idle;
        self.memory_map = LoadState::Idle;
    }

    /// Releases the Handles payload when switching away from the Handles tab.
    pub fn release_handles(&mut self) {
        self.handles_gen = self.handles_gen.wrapping_add(1);
        self.handles = LoadState::Idle;
    }

    /// Releases the Virtual Memory Map payload when switching away from the Memory tab.
    pub fn release_memory(&mut self) {
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.memory_map = LoadState::Idle;
    }

    pub fn next_overview_gen(&mut self) -> u64 {
        self.overview_gen = self.overview_gen.wrapping_add(1);
        self.overview_gen
    }

    pub fn next_threads_gen(&mut self) -> u64 {
        self.threads_gen = self.threads_gen.wrapping_add(1);
        self.threads_gen
    }

    pub fn next_modules_gen(&mut self) -> u64 {
        self.modules_gen = self.modules_gen.wrapping_add(1);
        self.modules_gen
    }

    pub fn next_sockets_gen(&mut self) -> u64 {
        self.sockets_gen = self.sockets_gen.wrapping_add(1);
        self.sockets_gen
    }

    pub fn next_handles_gen(&mut self) -> u64 {
        self.handles_gen = self.handles_gen.wrapping_add(1);
        self.handles_gen
    }

    pub fn next_memory_gen(&mut self) -> u64 {
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.memory_gen
    }
}

/// Returns `true` when `pid` is eligible for on-demand minidump export (excludes System Idle 0,
/// System kernel PID 4, and the current `rustmgr` process itself).
#[must_use]
pub(crate) fn can_dump_process(pid: u32) -> bool {
    pid > 4 && pid != std::process::id()
}

/// Shared mutable entity state for the `"Who locks this file?"` native `Dialog`.
#[derive(Debug, Clone, Default)]
pub struct FileLockFinderState {
    pub scan_gen: u64,
    pub closed: bool,
    pub scanning: bool,
    pub results: Option<Vec<FileLockerInfo>>,
    pub error: Option<String>,
}

/// Shared mutable entity state for the `Run new task` dialog.
#[derive(Debug, Clone, Default)]
pub struct RunTaskDialogState {
    pub elevated: bool,
    pub submitted: bool,
}

impl RunTaskDialogState {
    /// Atomically claims submission once so pressing Enter inside the `Input`
    /// cannot launch the command twice when both `InputEvent::PressEnter` and
    /// `Dialog`'s `Confirm` action fire for the same keypress.
    pub fn try_claim_submit(&mut self) -> bool {
        if self.submitted {
            return false;
        }
        self.submitted = true;
        true
    }
}

/// Identifies each vertically scrollable view/panel driven by the shared smooth mouse-wheel
/// interpolator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollTarget {
    Processes = 0,
    LessDetails = 1,
    PerfRail = 2,
    PerfDetail = 3,
    AppHistory = 4,
    Startup = 5,
    Users = 6,
    Details = 7,
    Services = 8,
    Settings = 9,
    Inspector = 10,
    InspectorList = 11,
}

impl ScrollTarget {
    const COUNT: usize = 12;
    const ALL: [Self; Self::COUNT] = [
        Self::Processes,
        Self::LessDetails,
        Self::PerfRail,
        Self::PerfDetail,
        Self::AppHistory,
        Self::Startup,
        Self::Users,
        Self::Details,
        Self::Services,
        Self::Settings,
        Self::Inspector,
        Self::InspectorList,
    ];
}

#[derive(Clone, Debug)]
struct SmoothScrollState {
    anim: ScalarAnim,
    active: bool,
    last_y: f32,
    last_written_y: f32,
}

impl Default for SmoothScrollState {
    fn default() -> Self {
        Self {
            anim: ScalarAnim::stationary(0.0),
            active: false,
            last_y: 0.0,
            last_written_y: 0.0,
        }
    }
}

/// Lightweight cubic ease-out scalar tween used for sidebar, inspector, group expand, and smooth scroll.
#[derive(Debug, Clone, Copy)]
struct ScalarAnim {
    from: f32,
    to: f32,
    started_at: Instant,
    duration_ms: f32,
}

impl ScalarAnim {
    fn stationary(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            // Avoid unchecked `Instant::now() - Duration::from_secs(1)`, which panics if system
            // monotonic uptime is < 1s; `from == to` already keeps `is_active() == false`.
            started_at: Instant::now(),
            duration_ms: 1.0,
        }
    }

    fn between(from: f32, to: f32, duration_ms: f32) -> Self {
        Self {
            from,
            to,
            started_at: Instant::now(),
            duration_ms: duration_ms.max(1.0),
        }
    }

    fn animate_to(&mut self, target: f32, duration_ms: f32) {
        let cur = self.value();
        if (cur - target).abs() < 0.001 && (self.to - target).abs() < 0.001 {
            self.from = target;
            self.to = target;
            return;
        }
        self.from = cur;
        self.to = target;
        self.started_at = Instant::now();
        self.duration_ms = duration_ms.max(1.0);
    }

    fn value(&self) -> f32 {
        let elapsed_ms = self.started_at.elapsed().as_secs_f32() * 1000.0;
        let t = (elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        // Cubic ease-out
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    fn is_active(&self) -> bool {
        (self.to - self.from).abs() > 0.001
            && self.started_at.elapsed().as_secs_f32() * 1000.0 < self.duration_ms
    }
}

/// Preset update speed choices matching Windows Task Manager.
pub const UPDATE_SPEEDS_MS: [(u64, &str); 3] = [(500, "0.5s"), (1000, "1.0s"), (2000, "2.0s")];

const SIDEBAR_EXPANDED_WIDTH: f32 = 228.0;
const SIDEBAR_COLLAPSED_WIDTH: f32 = 52.0;
const MOTION_DURATION_MS: f32 = 180.0;
/// Frame pacing for full-width Performance oscilloscope scrolling (~20 FPS).
/// A 60-second chart across ~880px advances ~14.7 px/sec (~0.73 px/frame at 20 FPS),
/// staying strictly sub-pixel smooth while slashing GPU/CPU path tessellation overhead.
const PERF_CHART_FRAME_INTERVAL: Duration = Duration::from_millis(50);
/// Frame pacing for `Performance -> CPU -> Logical Processors` multi-core grids (~10 FPS).
/// Compact ~180px core tiles advance only ~3 px/sec (~0.30 px/frame at 10 FPS — >3 frames
/// per pixel), cutting 12–32 core tile tessellation CPU by ~3x with identical smoothness.
const PERF_PER_CORE_FRAME_INTERVAL: Duration = Duration::from_millis(100);
/// Frame pacing for Eco 1 FPS charts mode (discrete 1000ms redraws, zero smooth animation loop).
const PERF_ECO_FRAME_INTERVAL: Duration = Duration::from_millis(1000);
/// Coalesced low-overhead frame pacing (8 FPS) exclusively while spawn/exit flash highlights fade.
const FLASH_ANIM_INTERVAL: Duration = Duration::from_millis(125);
const SPAWN_FLASH_DURATION: Duration = Duration::from_millis(1800);
const EXIT_FLASH_DURATION: Duration = Duration::from_millis(1400);
const MAX_EXITING_FLASHES: usize = 24;

/// Which tabular dataset an Export operation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    Processes,
    Details,
    Services,
}

impl ExportScope {
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Processes => "processes",
            Self::Details => "details",
            Self::Services => "services",
        }
    }
}

/// Optional process columns toggled via right-click table header or overflow menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleableColumn {
    Pid,
    Status,
    Cpu,
    Memory,
    Disk,
    Gpu,
    Threads,
}

/// Returns whether holding `Ctrl` should temporarily freeze process table updates.
#[must_use]
pub(crate) fn should_ctrl_freeze(
    modifiers_ctrl: bool,
    modifiers_alt: bool,
    window_active: bool,
    text_input_focused: bool,
    dialog_open: bool,
    tab: ActiveTab,
) -> bool {
    modifiers_ctrl
        && !modifiers_alt
        && window_active
        && !text_input_focused
        && !dialog_open
        && matches!(
            tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        )
}

/// Steps from `current` by `delta` rows, skipping non-selectable items (e.g. Category headers).
/// Uses `isize::MIN` for `Home` and `isize::MAX` for `End`.
#[must_use]
pub(crate) fn step_selectable_index(
    total: usize,
    current: Option<usize>,
    delta: isize,
    is_selectable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    if delta == isize::MIN {
        return (0..total).find(|&i| is_selectable(i));
    }
    if delta == isize::MAX {
        return (0..total).rev().find(|&i| is_selectable(i));
    }
    let Some(cur) = current.filter(|&i| i < total) else {
        return if delta >= 0 {
            (0..total).find(|&i| is_selectable(i))
        } else {
            (0..total).rev().find(|&i| is_selectable(i))
        };
    };
    if delta == 0 {
        return if is_selectable(cur) {
            Some(cur)
        } else {
            (cur..total)
                .find(|&i| is_selectable(i))
                .or_else(|| (0..cur).rev().find(|&i| is_selectable(i)))
        };
    }

    let target = if delta > 0 {
        cur.saturating_add(delta as usize).min(total - 1)
    } else {
        cur.saturating_sub(delta.unsigned_abs())
    };
    if delta > 0 {
        (target..total)
            .find(|&i| is_selectable(i))
            .or_else(|| (cur + 1..=target).rev().find(|&i| is_selectable(i)))
            .or(Some(cur))
    } else {
        (0..=target)
            .rev()
            .find(|&i| is_selectable(i))
            .or_else(|| (target..cur).find(|&i| is_selectable(i)))
            .or(Some(cur))
    }
}

fn tray_menu_labels(lang: Language, is_always_on_top: bool) -> TrayMenuLabels {
    let s = tr(lang);
    TrayMenuLabels {
        open: s.tray_open.to_string(),
        always_on_top: s.tray_always_on_top.to_string(),
        native_taskmgr: s.tray_native_taskmgr.to_string(),
        quit: s.tray_quit.to_string(),
        is_always_on_top,
    }
}

#[must_use]
pub(crate) fn format_tray_tooltip(snap: &SystemSnapshot, lang: Language) -> String {
    let s = tr(lang);
    format!(
        "rustmgr — {} {} · {} {} · GPU {}",
        s.cpu_short,
        format_percent_int(snap.cpu.total_percent),
        s.ram_short,
        format_percent_int(snap.memory.usage_percent),
        format_percent_int(snap.gpu.overall_percent),
    )
}

#[must_use]
fn perf_chart_should_animate(
    window_active: bool,
    tab: ActiveTab,
    less_details: bool,
    is_paused: bool,
    sequence: u64,
) -> bool {
    window_active && tab == ActiveTab::Performance && !less_details && !is_paused && sequence > 1
}

#[must_use]
fn perf_chart_frame_interval(
    resource: &PerfResource,
    cpu_view: CpuChartView,
    eco_1fps: bool,
) -> Duration {
    if eco_1fps {
        PERF_ECO_FRAME_INTERVAL
    } else if matches!(resource, PerfResource::Cpu) && cpu_view == CpuChartView::PerCore {
        PERF_PER_CORE_FRAME_INTERVAL
    } else {
        PERF_CHART_FRAME_INTERVAL
    }
}

/// Whether the operational footer has enough horizontal width to show the uptime clock
/// without clipping mid-timestamp at the 900px minimum window size.
#[must_use]
fn footer_shows_uptime(viewport_width: f32) -> bool {
    viewport_width >= 980.0
}

/// Cached `f32` ring-buffer slices for a single physical disk.
#[derive(Clone, Default)]
pub(crate) struct CachedDiskSeries {
    pub(crate) active: Arc<[f32]>,
    pub(crate) read: Arc<[f32]>,
    pub(crate) write: Arc<[f32]>,
}

/// Cached `f32` ring-buffer slices for a single network interface.
#[derive(Clone, Default)]
pub(crate) struct CachedNetworkSeries {
    pub(crate) recv: Arc<[f32]>,
    pub(crate) sent: Arc<[f32]>,
}

/// Cached `Arc<[f32]>` series derived from `SystemSnapshot::history` once per telemetry tick
/// so Performance animation frames never allocate or convert ring buffers per frame.
#[derive(Default)]
pub(crate) struct PerfChartCache {
    pub(crate) sequence: u64,
    pub(crate) cpu_total: Arc<[f32]>,
    pub(crate) cpu_per_core: Vec<Arc<[f32]>>,
    pub(crate) memory_percent: Arc<[f32]>,
    pub(crate) disk_active_percent: Arc<[f32]>,
    pub(crate) disk_throughput: Arc<[f32]>,
    pub(crate) network_recv: Arc<[f32]>,
    pub(crate) network_sent: Arc<[f32]>,
    pub(crate) gpu_percent: Arc<[f32]>,
    pub(crate) disks: FxHashMap<String, CachedDiskSeries>,
    pub(crate) networks: FxHashMap<u64, CachedNetworkSeries>,
    pub(crate) gpus: FxHashMap<(i32, u32), Arc<[f32]>>,
}

impl PerfChartCache {
    fn sync_from(&mut self, snap: &SystemSnapshot) {
        if self.sequence == snap.sequence && snap.sequence != 0 {
            return;
        }
        let hist = &snap.history;
        self.sequence = snap.sequence;
        self.cpu_total = hist.cpu_total.to_vec().into();
        self.cpu_per_core = hist
            .cpu_per_core
            .iter()
            .map(|rb| rb.to_vec().into())
            .collect();
        self.memory_percent = hist.memory_percent.to_vec().into();
        self.disk_active_percent = hist.disk_active_percent.to_vec().into();
        self.disk_throughput = hist
            .disk_throughput_bytes_per_sec
            .iter()
            .map(|&v| v as f32)
            .collect::<Vec<f32>>()
            .into();
        self.network_recv = hist
            .network_recv_bytes_per_sec
            .iter()
            .map(|&v| v as f32)
            .collect::<Vec<f32>>()
            .into();
        self.network_sent = hist
            .network_sent_bytes_per_sec
            .iter()
            .map(|&v| v as f32)
            .collect::<Vec<f32>>()
            .into();
        self.gpu_percent = hist.gpu_percent.to_vec().into();

        self.disks.clear();
        for (name, dh) in &hist.disks {
            self.disks.insert(
                name.clone(),
                CachedDiskSeries {
                    active: dh.active_percent.to_vec().into(),
                    read: dh
                        .read_bytes_per_sec
                        .iter()
                        .map(|&v| v as f32)
                        .collect::<Vec<f32>>()
                        .into(),
                    write: dh
                        .write_bytes_per_sec
                        .iter()
                        .map(|&v| v as f32)
                        .collect::<Vec<f32>>()
                        .into(),
                },
            );
        }

        self.networks.clear();
        for (&luid, nh) in &hist.networks {
            self.networks.insert(
                luid,
                CachedNetworkSeries {
                    recv: nh
                        .recv_bytes_per_sec
                        .iter()
                        .map(|&v| v as f32)
                        .collect::<Vec<f32>>()
                        .into(),
                    sent: nh
                        .sent_bytes_per_sec
                        .iter()
                        .map(|&v| v as f32)
                        .collect::<Vec<f32>>()
                        .into(),
                },
            );
        }

        self.gpus.clear();
        for (&luid, rb) in &hist.gpus {
            self.gpus.insert(luid, rb.to_vec().into());
        }
    }
}

/// Resolves whether category grouping (`Apps` / `Background` / `Windows`) is active for the
/// current sort column. Matches native Windows Task Manager: sorting by a live resource column
/// (`CPU`, `Memory`, `Disk`, `GPU`, etc.) ungroups by default so top background consumers
/// (e.g. `webwallpaper64.exe`, `MsMpEng.exe`, `dwm.exe`) appear immediately at Row #1, while
/// sorting by `Name` follows `pref_group_by_type` and an explicit toolbar/settings override
/// is always honored.
#[must_use]
pub(crate) fn effective_group_by_type_for_sort(
    pref_group_by_type: bool,
    override_group_by_type: Option<bool>,
    sort_column: UiSortColumn,
) -> bool {
    if let Some(forced) = override_group_by_type {
        return forced;
    }
    match sort_column {
        UiSortColumn::Core(ProcessSortColumn::Name) => pref_group_by_type,
        _ => false,
    }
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

    /// Prunes exited process keys from sets so long-running sessions never grow unbounded.
    fn prune_stale_state(&mut self) {
        if self.collapsed_tree_nodes.len() > 64 {
            let live: FxHashSet<ProcessKey> = self
                .snapshot
                .processes
                .iter()
                .map(ProcessInfo::key)
                .collect();
            self.collapsed_tree_nodes.retain(|k| live.contains(k));
        }
        // If selected process exited, keep closing snapshot briefly and animate inspector shut.
        if let Some(sel_key) = self.selected_process {
            let still_alive = self.snapshot.processes.iter().any(|p| p.key() == sel_key);
            if !still_alive {
                self.selected_process = None;
                self.selected_priority = None;
                self.pinned_anchor = None;
                self.inspector.reset_for_target(None);
                self.inspector_anim.animate_to(0.0, MOTION_DURATION_MS);
            }
        }
    }

    pub(crate) fn apply_incoming_snapshot(
        &mut self,
        snap: Arc<SystemSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let measured_ms = now.duration_since(self.last_tick_at).as_secs_f32() * 1000.0;
        let target_ms = self.prefs.poll_interval_ms as f32;
        if measured_ms >= target_ms * 0.5 && measured_ms <= target_ms * 1.8 {
            self.tick_interval_ms = (self.tick_interval_ms * 0.7 + measured_ms * 0.3)
                .clamp(target_ms * 0.75, target_ms * 1.35);
        } else {
            self.tick_interval_ms = target_ms;
        }

        if self.prefs.highlight_process_lifecycle {
            let mut next_keys: FxHashSet<ProcessKey> =
                FxHashSet::with_capacity_and_hasher(snap.processes.len(), Default::default());
            if self.known_process_keys.is_empty() {
                for p in &snap.processes {
                    if p.pid != 0 {
                        next_keys.insert(p.key());
                    }
                }
            } else {
                for p in &snap.processes {
                    if p.pid == 0 {
                        continue;
                    }
                    let key = p.key();
                    next_keys.insert(key);
                    if !self.known_process_keys.contains(&key) {
                        self.spawn_flashes.insert(key, now);
                    }
                }
                for old_p in &self.snapshot.processes {
                    if old_p.pid != 0 && !next_keys.contains(&old_p.key()) {
                        self.exiting_flashes.push((old_p.clone(), now));
                    }
                }
                if self.exiting_flashes.len() > MAX_EXITING_FLASHES {
                    let excess = self.exiting_flashes.len() - MAX_EXITING_FLASHES;
                    self.exiting_flashes.drain(0..excess);
                }
            }
            self.known_process_keys = next_keys;
        } else {
            self.known_process_keys.clear();
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
        }

        self.spawn_flashes
            .retain(|_, started| now.saturating_duration_since(*started) < SPAWN_FLASH_DURATION);
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);

        self.snapshot = snap;
        self.last_tick_at = now;
        self.prune_stale_state();
        self.trigger_port_search_if_needed(cx);
        self.projected_dirty = true;
        self.update_tray_tooltip();
    }

    #[must_use]
    pub(crate) fn spawn_flash_fraction(&self, key: ProcessKey) -> f32 {
        if !self.prefs.highlight_process_lifecycle {
            return 0.0;
        }
        let Some(&started) = self.spawn_flashes.get(&key) else {
            return 0.0;
        };
        let elapsed = started.elapsed();
        if elapsed >= SPAWN_FLASH_DURATION {
            return 0.0;
        }
        (1.0 - elapsed.as_secs_f32() / SPAWN_FLASH_DURATION.as_secs_f32()).clamp(0.0, 1.0)
    }

    #[must_use]
    fn active_exiting_rows(&mut self) -> Vec<(ProcessInfo, f32)> {
        if !self.prefs.highlight_process_lifecycle || self.exiting_flashes.is_empty() {
            self.exiting_flashes.clear();
            return Vec::new();
        }
        let now = Instant::now();
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);
        self.exiting_flashes
            .iter()
            .filter_map(|(proc, started)| {
                let elapsed = now.saturating_duration_since(*started);
                if elapsed >= EXIT_FLASH_DURATION {
                    None
                } else {
                    let fade = (1.0 - elapsed.as_secs_f32() / EXIT_FLASH_DURATION.as_secs_f32())
                        .clamp(0.0, 1.0);
                    Some((proc.clone(), fade))
                }
            })
            .collect()
    }

    #[must_use]
    fn has_active_flashes(&mut self) -> bool {
        if !self.prefs.highlight_process_lifecycle {
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
            return false;
        }
        let now = Instant::now();
        self.spawn_flashes
            .retain(|_, started| now.saturating_duration_since(*started) < SPAWN_FLASH_DURATION);
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);
        !self.spawn_flashes.is_empty() || !self.exiting_flashes.is_empty()
    }

    #[must_use]
    pub(crate) fn effective_paused(&self) -> bool {
        self.is_paused || self.ctrl_freeze_active
    }

    pub(crate) fn clear_ctrl_freeze(&mut self, cx: &mut Context<Self>) {
        if !self.ctrl_freeze_active && self.pending_snapshot_during_ctrl.is_none() {
            return;
        }
        self.ctrl_freeze_active = false;
        if let Some(pending) = self.pending_snapshot_during_ctrl.take() {
            self.apply_incoming_snapshot(pending, cx);
        }
        cx.notify();
    }

    fn update_tray_tooltip(&self) {
        if let Some(tray) = &self.tray {
            tray.update_tooltip(&format_tray_tooltip(&self.snapshot, self.prefs.language));
        }
    }

    fn sync_tray_menu(&self) {
        if let Some(tray) = &self.tray {
            tray.update_menu(tray_menu_labels(
                self.prefs.language,
                self.prefs.always_on_top,
            ));
        }
    }

    fn sync_tray_controller(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.prefs.show_tray_icon {
            self.tray = None;
            self.tray_bridge_gen = self.tray_bridge_gen.wrapping_add(1);
            return;
        }
        if self.tray.is_some() {
            self.sync_tray_menu();
            self.update_tray_tooltip();
            return;
        }
        let Ok((ctrl, tray_rx)) = TrayController::new(
            format_tray_tooltip(&self.snapshot, self.prefs.language),
            tray_menu_labels(self.prefs.language, self.prefs.always_on_top),
        ) else {
            return;
        };
        self.tray = Some(ctrl);
        self.tray_bridge_gen = self.tray_bridge_gen.wrapping_add(1);
        let bridge_gen = self.tray_bridge_gen;
        let (async_tx, async_rx) = flume::unbounded::<TrayEvent>();
        std::thread::Builder::new()
            .name("rustmgr-tray-bridge".to_string())
            .spawn(move || {
                while let Ok(ev) = tray_rx.recv() {
                    if async_tx.send(ev).is_err() {
                        break;
                    }
                }
            })
            .ok();

        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = async_rx.recv_async().await {
                let keep = cx.update_window(window_handle, |_, window, cx| {
                    this.update(cx, |app, cx| {
                        if app.tray_bridge_gen != bridge_gen {
                            return false;
                        }
                        match ev {
                            TrayEvent::Restore => {
                                let _ = restore_current_process_main_window();
                                window.activate_window();
                                cx.activate(true);
                            }
                            TrayEvent::ToggleAlwaysOnTop => {
                                app.toggle_always_on_top(window, cx);
                            }
                            TrayEvent::OpenNativeTaskMgr => {
                                app.action_launch_native_taskmgr(window, cx);
                            }
                            TrayEvent::Quit => {
                                app.save_session_state(window);
                                app.tray = None;
                                app.tray_bridge_gen = app.tray_bridge_gen.wrapping_add(1);
                                cx.quit();
                                return false;
                            }
                        }
                        true
                    })
                    .unwrap_or(false)
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Advances the phase-locked continuous oscilloscope head (`chart_scroll_head`) by `dt`
    /// with gentle proportional drift correction so charts glide at constant C1 velocity with
    /// zero tick snap-back and zero freeze even across early/late OS scheduling jitter.
    pub(crate) fn advance_chart_scroll(&mut self, window_active: bool) {
        self.last_window_active = window_active;
        let now = Instant::now();
        let dt_secs = now
            .duration_since(self.chart_last_frame_at)
            .as_secs_f64()
            .clamp(0.0, 0.15);
        self.chart_last_frame_at = now;

        let seq = self.snapshot.sequence as f64;
        if seq <= 1.0 || self.prefs.eco_charts_1fps || !window_active {
            self.chart_scroll_head = seq;
            return;
        }
        if self.is_paused {
            return;
        }

        // Catch up cleanly after returning from another tab or long sleep.
        if (seq - self.chart_scroll_head) > 2.25 || self.chart_scroll_head > seq {
            self.chart_scroll_head = (seq - 1.0).max(0.0);
            return;
        }

        let interval_secs = (f64::from(self.tick_interval_ms) / 1000.0).max(0.1);
        let base_rate = 1.0 / interval_secs;
        let elapsed_frac = (self.last_tick_at.elapsed().as_secs_f64() / interval_secs).min(1.45);
        // Ideal target lags ~0.5..1.5 ticks behind newest so `scroll_lag` stays centered around 1.0,
        // keeping 1 known off-screen right anchor for C1 Bézier tangents and absorbing +/-450ms jitter.
        let ideal_head = (seq - 1.5 + elapsed_frac).clamp(0.0, seq);
        let error = ideal_head - self.chart_scroll_head;
        let vel = (base_rate * (1.0 + (error * 0.65).clamp(-0.45, 0.55))).max(base_rate * 0.4);
        self.chart_scroll_head =
            (self.chart_scroll_head + vel * dt_secs).clamp((seq - 2.0).max(0.0), seq);
    }

    /// Returns the continuous scroll lag in sample units (`0.0..=2.0`) for `charts.rs`.
    #[must_use]
    pub(crate) fn chart_scroll_lag(&self) -> f32 {
        if self.is_paused
            || self.prefs.eco_charts_1fps
            || !self.last_window_active
            || self.snapshot.sequence <= 1
        {
            return 0.0;
        }
        let seq = self.snapshot.sequence as f64;
        (seq - self.chart_scroll_head).clamp(0.0, 2.0) as f32
    }

    /// Returns the smoothly animated left sidebar width in logical pixels (`52.0..=212.0`).
    #[must_use]
    pub(crate) fn animated_sidebar_width(&self) -> f32 {
        self.sidebar_width_anim.value()
    }

    /// Returns the smoothly animated right Process Inspector openness fraction (`0.0..=1.0`).
    #[must_use]
    pub(crate) fn animated_inspector_fraction(&self) -> f32 {
        self.inspector_anim.value()
    }

    /// Returns whether category grouping (`Apps` / `Background` / `Windows`) is currently active.
    #[must_use]
    pub(crate) fn effective_group_by_type(&self) -> bool {
        effective_group_by_type_for_sort(
            self.prefs.group_by_type,
            self.group_by_type_override,
            self.sort_column,
        )
    }

    /// Recomputes cached process rows only when underlying data, sorting, search, or animations changed.
    pub(crate) fn ensure_projected(&mut self) {
        if !self.projected_dirty && self.group_anims.is_empty() && self.exiting_flashes.is_empty() {
            return;
        }

        // Advance active group expand/collapse animations and prune finished entries.
        let mut group_progress: FxHashMap<String, f32> = FxHashMap::default();
        self.group_anims.retain(|key, anim| {
            let v = anim.value();
            let active = anim.is_active();
            if active {
                group_progress.insert(key.clone(), v);
            }
            active
        });

        let exiting_rows = self.active_exiting_rows();
        let group_by_type = self.effective_group_by_type();
        let pinned_ref = if self.prefs.keep_selected_in_place {
            self.pinned_anchor.as_ref().map(|(t, idx)| (t, *idx))
        } else {
            None
        };

        let port_match_pids = parse_port_query(self.search_query.as_ref()).and_then(|port| {
            self.port_search_cache
                .as_ref()
                .filter(|(cached_port, _)| *cached_port == port)
                .map(|(_, pids)| pids)
        });

        self.projected = project_process_rows(
            ProcessProjectionInput {
                processes: &self.snapshot.processes,
                per_process_gpu: &self.snapshot.gpu.per_process_gpu_percent,
                view_mode: self.view_mode,
                sort_column: self.sort_column,
                sort_direction: self.sort_direction,
                search_query: self.search_query.as_ref(),
                port_match_pids,
                quick_filter: self.quick_filter,
                exiting_rows: &exiting_rows,
                expanded_groups: &self.expanded_groups,
                group_anim_progress: &group_progress,
                collapsed_tree_nodes: &self.collapsed_tree_nodes,
                group_by_type,
                exclude_idle_process: true,
                pinned_anchor: pinned_ref,
            },
            &mut self.searcher,
        );

        // Keep pinned anchor synchronized with actual resulting index if constrained by section bounds.
        if let Some((target, _)) = &self.pinned_anchor
            && let Some(actual_idx) =
                find_target_row_index(&self.projected.rows, &self.snapshot.processes, target)
        {
            self.pinned_anchor = Some((target.clone(), actual_idx));
        }

        self.projected_dirty = false;
    }

    /// Looks up the currently selected [`ProcessInfo`] in the active snapshot.
    #[must_use]
    pub(crate) fn selected_process_info(&self) -> Option<&ProcessInfo> {
        let key = self.selected_process?;
        self.snapshot.processes.iter().find(|p| p.key() == key)
    }

    /// Selects a process row or grouped executable header, updating pinned anchor and inspector motion.
    pub(crate) fn select_process_row(
        &mut self,
        key: Option<ProcessKey>,
        pid: Option<u32>,
        group_key: Option<String>,
        row_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if key.is_none() && self.selected_process.is_some() {
            self.closing_inspector_snapshot = self.selected_process_info().cloned();
        }
        self.selected_process = key;
        self.selected_group_key = group_key.clone();
        self.selected_priority = None;

        if let Some(info) = self.selected_process_info().cloned() {
            self.closing_inspector_snapshot = Some(info);
        }

        let target = group_key
            .map(PinnedTarget::Group)
            .or_else(|| key.map(PinnedTarget::Process));
        if self.prefs.keep_selected_in_place {
            if let Some(t) = target {
                let idx = row_idx
                    .or_else(|| {
                        find_target_row_index(&self.projected.rows, &self.snapshot.processes, &t)
                    })
                    .unwrap_or(0);
                self.pinned_anchor = Some((t, idx));
            } else {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }

        let want_inspector = self.prefs.show_process_inspector && self.selected_process.is_some();
        self.inspector_anim
            .animate_to(if want_inspector { 1.0 } else { 0.0 }, MOTION_DURATION_MS);
        self.sync_inspector_for_selection(cx);
        cx.notify();

        if let Some(pid) = pid {
            cx.spawn(async move |this, cx| {
                let prio = cx
                    .background_executor()
                    .spawn(async move { get_priority(pid).ok() })
                    .await;
                if let Some(prio) = prio {
                    let _ = this.update(cx, |app, cx| {
                        if app.selected_process.is_some_and(|k| k.pid == pid) {
                            app.selected_priority = Some((pid, prio));
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }

    /// Resolves the underlying `ScrollHandle` for any smoothly scrolled panel or list.
    fn scroll_base_handle(&self, target: ScrollTarget) -> ScrollHandle {
        match target {
            ScrollTarget::Processes => self.scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::LessDetails => self.less_details_scroll_handle.clone(),
            ScrollTarget::PerfRail => self.perf_rail_scroll_handle.clone(),
            ScrollTarget::PerfDetail => self.perf_detail_scroll_handle.clone(),
            ScrollTarget::AppHistory => self
                .app_history_scroll_handle
                .0
                .borrow()
                .base_handle
                .clone(),
            ScrollTarget::Startup => self.startup_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Users => self.users_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Details => self.details_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Services => self.services_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Settings => self.settings_scroll_handle.clone(),
            ScrollTarget::Inspector => self.inspector_scroll_handle.clone(),
            ScrollTarget::InspectorList => self
                .inspector_list_scroll_handle
                .0
                .borrow()
                .base_handle
                .clone(),
        }
    }

    /// Smoothly eases discrete mouse-wheel scrolling on any tab or scrollable panel without
    /// double-scrolling, horizontal drift, or bouncing at the top/bottom boundaries.
    pub(crate) fn handle_smooth_wheel(
        &mut self,
        target: ScrollTarget,
        ev: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pixel_delta = ev.delta.pixel_delta(window.line_height());
        let delta_x = f32::from(pixel_delta.x);
        let delta_y = f32::from(pixel_delta.y);

        let idx = target as usize;
        // Shift+Wheel or predominantly horizontal trackpad gestures are horizontal scrolls.
        if ev.modifiers.shift || (delta_x.abs() >= 0.5 && delta_x.abs() > delta_y.abs()) {
            self.smooth_scrolls[idx].active = false;
            if target == ScrollTarget::Processes && ev.modifiers.shift && delta_x.abs() < 0.5 {
                self.scroll_process_table_horizontally(delta_y, cx);
                cx.stop_propagation();
            }
            return;
        }

        // Prevent vertical mouse-wheel events from bubbling into `process-table-hscroll`.
        if target == ScrollTarget::Processes && delta_y.abs() >= 0.5 {
            cx.stop_propagation();
        }

        // Trackpad pixel scrolls are already silky smooth; ease discrete mouse-wheel line steps.
        if !matches!(ev.delta, ScrollDelta::Lines(_)) {
            self.smooth_scrolls[idx].active = false;
            return;
        }
        if !delta_y.is_finite() || delta_y.abs() < 0.5 {
            return;
        }

        let base = self.scroll_base_handle(target);
        let offset = base.offset();
        let max_y = f32::from(base.max_offset().height).max(0.0);

        let state = &mut self.smooth_scrolls[idx];
        let Some((pre_y, target_y)) = compute_smooth_wheel_target(
            state.active,
            state.anim.value(),
            state.anim.to,
            state.last_y,
            delta_y,
            max_y,
        ) else {
            // Already clamped at the top or bottom boundary (or list doesn't overflow) —
            // keep native clamped offset without bouncing.
            state.active = false;
            state.last_y = f32::from(offset.y).clamp(-max_y, 0.0);
            return;
        };

        base.set_offset(point(offset.x, px(pre_y)));
        state.last_written_y = pre_y;
        state.anim = ScalarAnim::between(pre_y, target_y, 130.0);
        state.active = true;
        // NOTE: Never call `window.request_animation_frame()` here! In GPUI 0.2.2,
        // `request_animation_frame()` calls `window.current_view()`, which panics outside
        // `request_layout`/`prepaint`/`paint` (debug_assert in debug, Option::unwrap in release).
        // `cx.notify()` schedules `RustMgrApp::render`, which safely drives subsequent frames.
        cx.notify();
    }

    /// Translates `Shift + Wheel` on the Processes table into clamped horizontal scrolling
    /// while `restrict_scroll_to_axis` blocks accidental horizontal drift on vertical wheel ticks.
    pub(crate) fn scroll_process_table_horizontally(
        &mut self,
        delta_x: f32,
        cx: &mut Context<Self>,
    ) {
        if !delta_x.is_finite() || delta_x.abs() < 0.5 {
            return;
        }
        let max_x = f32::from(self.table_hscroll_handle.max_offset().width).max(0.0);
        if max_x <= 0.5 {
            return;
        }
        let cur = self.table_hscroll_handle.offset();
        let next_x = (f32::from(cur.x) + delta_x).clamp(-max_x, 0.0);
        if (next_x - f32::from(cur.x)).abs() >= 0.5 {
            self.table_hscroll_handle
                .set_offset(point(px(next_x), cur.y));
            cx.notify();
        }
    }

    /// Cancels any active smooth-wheel tween and resets the given scroll container back to top.
    pub(crate) fn reset_scroll_to_top(&mut self, target: ScrollTarget) {
        let state = &mut self.smooth_scrolls[target as usize];
        state.active = false;
        state.last_y = 0.0;
        state.last_written_y = 0.0;
        let base = self.scroll_base_handle(target);
        let offset = base.offset();
        base.set_offset(point(offset.x, px(0.0)));
        if target == ScrollTarget::Processes {
            self.scroll_handle
                .scroll_to_item(0, gpui::ScrollStrategy::Top);
        } else if target == ScrollTarget::InspectorList {
            self.inspector_list_scroll_handle
                .scroll_to_item(0, gpui::ScrollStrategy::Top);
        }
    }

    /// Cancels any active smooth-wheel tween and resets the Processes table scroll position to top.
    fn reset_process_scroll_to_top(&mut self) {
        self.reset_scroll_to_top(ScrollTarget::Processes);
    }

    /// Starts an interactive column width drag operation.
    pub(crate) fn begin_column_resize(
        &mut self,
        col: ResizableColumn,
        start_x: f32,
        start_width: f32,
        cx: &mut Context<Self>,
    ) {
        self.resizing_column = Some((col, start_x, start_width));
        cx.notify();
    }

    /// Resets a single column back to its default width.
    pub(crate) fn reset_single_column_width(
        &mut self,
        col: ResizableColumn,
        cx: &mut Context<Self>,
    ) {
        let def = ProcessColumnWidths::default();
        match col {
            ResizableColumn::Name => self.prefs.column_widths.name = def.name,
            ResizableColumn::Pid => self.prefs.column_widths.pid = def.pid,
            ResizableColumn::Status => self.prefs.column_widths.status = def.status,
            ResizableColumn::Cpu => self.prefs.column_widths.cpu = def.cpu,
            ResizableColumn::Memory => self.prefs.column_widths.memory = def.memory,
            ResizableColumn::Disk => self.prefs.column_widths.disk = def.disk,
            ResizableColumn::Gpu => self.prefs.column_widths.gpu = def.gpu,
            ResizableColumn::Threads => self.prefs.column_widths.threads = def.threads,
        }
        self.prefs.save();
        cx.notify();
    }

    /// Resets all process table columns back to their default widths.
    pub(crate) fn reset_all_column_widths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.column_widths = ProcessColumnWidths::default();
        self.prefs.save();
        self.notify_info(tr(self.prefs.language).notif_columns_reset, window, cx);
        cx.notify();
    }

    /// Cancels all active smooth-wheel tweens (e.g., when switching tabs or toggling Less Details).
    fn cancel_all_smooth_scrolls(&mut self) {
        for state in &mut self.smooth_scrolls {
            state.active = false;
        }
    }

    pub(crate) fn set_active_tab(&mut self, tab: ActiveTab, cx: &mut Context<Self>) {
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if self.active_tab != tab {
            self.cancel_all_smooth_scrolls();
            if !matches!(
                tab,
                ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
            ) {
                self.clear_ctrl_freeze(cx);
            }
            if !self.extra_search_query.is_empty() {
                self.extra_search_query = SharedString::default();
                self.extra_search_clear_pending = true;
            }
            self.active_tab = tab;
            if tab == ActiveTab::Startup && self.startup_entries.is_none() {
                self.refresh_startup_entries(cx);
            } else if tab == ActiveTab::Services && self.services_list.is_none() {
                self.refresh_services_list(cx);
            } else if tab == ActiveTab::Settings {
                self.refresh_system_integration_status(cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn set_theme_style(
        &mut self,
        style: ThemeStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.theme.style == style {
            return;
        }
        self.prefs.theme.style = style;
        self.apply_theme(window, cx);
    }

    pub(crate) fn set_color_mode(
        &mut self,
        mode: ColorMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.theme.mode == mode {
            return;
        }
        self.prefs.theme.mode = mode;
        self.apply_theme(window, cx);
    }

    pub(crate) fn toggle_color_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.prefs.theme.mode.toggle();
        self.set_color_mode(next, window, cx);
    }

    pub(crate) fn set_language(
        &mut self,
        lang: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.language == lang {
            return;
        }
        self.prefs.language = lang;
        self.prefs.save();
        let placeholder = tr(lang).search_placeholder;
        self.search_input
            .update(cx, |inp, cx| inp.set_placeholder(placeholder, window, cx));
        self.extra_search_input
            .update(cx, |inp, cx| inp.set_placeholder(placeholder, window, cx));
        window.set_window_title(&window_title_for_elevation(self.is_elevated, lang));
        self.sync_tray_menu();
        self.update_tray_tooltip();
        window.refresh();
        cx.notify();
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev_bg = self.palette.window_background;
        self.palette = ThemePalette::for_theme(self.prefs.theme);
        self.palette.apply_to_gpui_theme(cx);
        if self.palette.window_background != prev_bg {
            window.set_background_appearance(self.palette.window_background);
        }
        self.prefs.save();
        window.refresh();
        cx.notify();
    }

    pub(crate) fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.is_paused == paused {
            return;
        }
        self.is_paused = paused;
        self.poller.set_paused(self.is_paused);
        if !paused {
            self.last_tick_at = Instant::now();
        }
        cx.notify();
    }

    pub(crate) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.set_paused(!self.is_paused, cx);
    }

    /// Toggles Eco 1 FPS chart mode (1000ms snapped updates without 20–30 FPS animation loops).
    pub(crate) fn set_eco_charts_1fps(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.eco_charts_1fps == enabled {
            return;
        }
        self.prefs.eco_charts_1fps = enabled;
        self.prefs.save();
        let seq = self.snapshot.sequence as f64;
        self.chart_last_frame_at = Instant::now();
        if enabled {
            self.chart_scroll_head = seq;
            self.perf_chart_cache.sync_from(&self.snapshot);
            self.last_eco_chart_sync = Instant::now();
        } else {
            self.chart_scroll_head = (seq - 1.0).max(0.0);
        }
        cx.notify();
    }

    pub(crate) fn set_poll_interval(
        &mut self,
        ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.poll_interval_ms == ms {
            return;
        }
        self.prefs.poll_interval_ms = ms;
        self.tick_interval_ms = ms as f32;
        self.poller.set_interval(Duration::from_millis(ms));
        self.prefs.save();
        self.notify_info(format!("{:.1}s", ms as f64 / 1000.0), window, cx);
        cx.notify();
    }

    pub(crate) fn cycle_poll_interval(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let idx = UPDATE_SPEEDS_MS
            .iter()
            .position(|&(ms, _)| ms == self.prefs.poll_interval_ms)
            .unwrap_or(1);
        let next_ms = UPDATE_SPEEDS_MS[(idx + 1) % UPDATE_SPEEDS_MS.len()].0;
        self.set_poll_interval(next_ms, window, cx);
    }

    pub(crate) fn toggle_sidebar_collapsed(&mut self, cx: &mut Context<Self>) {
        let next = !self.prefs.sidebar_collapsed;
        self.set_sidebar_collapsed(next, cx);
    }

    pub(crate) fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.prefs.sidebar_collapsed == collapsed {
            return;
        }
        self.prefs.sidebar_collapsed = collapsed;
        self.prefs.save();
        let target_w = if collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_EXPANDED_WIDTH
        };
        self.sidebar_width_anim
            .animate_to(target_w, MOTION_DURATION_MS);
        cx.notify();
    }

    pub(crate) fn set_show_inspector(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.prefs.show_process_inspector == show {
            return;
        }
        self.prefs.show_process_inspector = show;
        self.prefs.save();
        if !show && let Some(info) = self.selected_process_info().cloned() {
            self.closing_inspector_snapshot = Some(info);
        }
        let target = if show && self.selected_process.is_some() {
            1.0
        } else {
            0.0
        };
        self.inspector_anim.animate_to(target, MOTION_DURATION_MS);
        if show && self.selected_process.is_some() {
            self.sync_inspector_for_selection(cx);
        }
        cx.notify();
    }

    // --- Phase 3: Port Search & Deep Process Inspector Background Loaders ---

    /// Resolves `:PORT` / `port:PORT` search queries off the UI thread via `GetExtendedTcpTable`/`GetExtendedUdpTable`.
    pub(crate) fn trigger_port_search_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(port) = parse_port_query(self.search_query.as_ref()) else {
            if self.port_search_cache.is_some() {
                self.port_search_cache = None;
            }
            return;
        };
        self.port_search_gen = self.port_search_gen.wrapping_add(1);
        let req_gen = self.port_search_gen;
        cx.spawn(async move |this, cx| {
            let pids: FxHashSet<u32> = cx
                .background_executor()
                .spawn(async move {
                    find_sockets_by_port(port)
                        .into_iter()
                        .map(|s| s.pid)
                        .collect()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.port_search_gen == req_gen
                    && parse_port_query(app.search_query.as_ref()) == Some(port)
                {
                    app.port_search_cache = Some((port, pids));
                    app.projected_dirty = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Resolves a process's GPUI `RenderImage` icon, requesting lazy background STA extraction
    /// via `sys_core::process::metadata` only when the row is actually rendered on screen.
    pub(crate) fn resolve_process_icon(
        &mut self,
        proc: &ProcessInfo,
        window: &mut Window,
    ) -> Option<Arc<gpui::RenderImage>> {
        let meta = proc.metadata.as_deref()?;
        if let Some(ic) = meta.icon.as_ref() {
            return self.icon_cache.get_or_insert(ic, window);
        }
        let exe_path = meta.exe_path.as_deref()?;
        let ic = get_or_request_icon_for_path(exe_path)?;
        self.icon_cache.get_or_insert(&ic, window)
    }

    /// Synchronizes deep inspector background loads with the current selection & active inspector tab.
    pub(crate) fn sync_inspector_for_selection(&mut self, cx: &mut Context<Self>) {
        let key = self.selected_process;
        if self.inspector.target_key != key {
            self.inspector.reset_for_target(key);
        }
        if !self.prefs.show_process_inspector {
            return;
        }
        let Some(sel) = key else {
            return;
        };
        let pid = sel.pid;

        // Always load Overview (PEB + Token) when idle so the Overview cards populate immediately.
        if matches!(self.inspector.peb, LoadState::Idle)
            && matches!(self.inspector.token, LoadState::Idle)
        {
            self.load_inspector_overview(pid, cx);
        }

        // Also eagerly load the currently selected non-Overview tab if it is Idle.
        match self.inspector.active_tab {
            InspectorTab::Overview => {}
            InspectorTab::Threads => {
                if matches!(self.inspector.threads, LoadState::Idle) {
                    self.load_inspector_threads(pid, true, cx);
                }
            }
            InspectorTab::Modules => {
                if matches!(self.inspector.modules, LoadState::Idle) {
                    self.load_inspector_modules(pid, cx);
                }
            }
            InspectorTab::Network => {
                if matches!(self.inspector.sockets, LoadState::Idle) {
                    self.load_inspector_sockets(pid, cx);
                }
            }
            InspectorTab::Handles => {
                if matches!(self.inspector.handles, LoadState::Idle) {
                    self.load_inspector_handles(pid, cx);
                }
            }
            InspectorTab::Memory => {
                if matches!(self.inspector.memory_map, LoadState::Idle) {
                    self.load_inspector_memory(pid, cx);
                }
            }
        }
    }

    /// Switches the active tab inside the right-hand Process Inspector drawer.
    pub(crate) fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        if self.inspector.active_tab == tab {
            return;
        }
        let prev = self.inspector.active_tab;
        if prev == InspectorTab::Handles {
            self.inspector.release_handles();
        } else if prev == InspectorTab::Memory {
            self.inspector.release_memory();
        }
        self.inspector.active_tab = tab;
        self.reset_scroll_to_top(ScrollTarget::Inspector);
        self.reset_scroll_to_top(ScrollTarget::InspectorList);
        self.sync_inspector_for_selection(cx);
        cx.notify();
    }

    /// Updates the Memory Map filter chip and resets the virtualized inspector list to the top.
    pub(crate) fn set_memory_filter(&mut self, filter: MemoryRegionFilter, cx: &mut Context<Self>) {
        if self.inspector.memory_filter == filter {
            return;
        }
        self.inspector.memory_filter = filter;
        self.reset_scroll_to_top(ScrollTarget::InspectorList);
        cx.notify();
    }

    /// Forces a fresh off-UI refresh of the active Deep Process Inspector tab.
    /// Each per-tab loader bumps its own monotonic generation so stale in-flight requests
    /// (including streaming module signature verification batches) are discarded cleanly.
    pub(crate) fn refresh_active_inspector_tab(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.selected_process else {
            return;
        };
        let pid = sel.pid;
        match self.inspector.active_tab {
            InspectorTab::Overview => self.load_inspector_overview(pid, cx),
            InspectorTab::Threads => self.load_inspector_threads(pid, false, cx),
            InspectorTab::Modules => self.load_inspector_modules(pid, cx),
            InspectorTab::Network => self.load_inspector_sockets(pid, cx),
            InspectorTab::Handles => self.load_inspector_handles(pid, cx),
            InspectorTab::Memory => self.load_inspector_memory(pid, cx),
        }
        cx.notify();
    }

    fn load_inspector_overview(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_overview_gen();
        self.inspector.peb = LoadState::Loading;
        self.inspector.token = LoadState::Loading;
        let use_service = self.service_connected;
        cx.spawn(async move |this, cx| {
            let (peb_res, tok_res, service_dropped) = cx
                .background_executor()
                .spawn(async move {
                    let mut peb_res = inspect_peb(pid);
                    let mut tok_res = inspect_token(pid);
                    let need_peb = matches!(&peb_res, Err(e) if e.is_access_denied());
                    let need_tok = matches!(&tok_res, Err(e) if e.is_access_denied());
                    let mut service_dropped = false;

                    if use_service && (need_peb || need_tok) {
                        match ServiceClient::new().inspect_process(pid) {
                            Ok(elev) => {
                                if need_peb && let Some(peb) = elev.peb {
                                    peb_res = Ok(peb);
                                }
                                if need_tok && let Some(tok) = elev.token {
                                    tok_res = Ok(tok);
                                }
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                service_dropped = true;
                            }
                            Err(_) => {}
                        }
                    }

                    (peb_res, tok_res, service_dropped)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if service_dropped {
                    app.service_connected = false;
                }
                if app.inspector.overview_gen != req_gen {
                    if service_dropped {
                        cx.notify();
                    }
                    return;
                }
                app.inspector.peb = map_sys_result(peb_res);
                app.inspector.token = map_sys_result(tok_res);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_inspector_threads(&mut self, pid: u32, auto_followup: bool, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_threads_gen();
        if matches!(self.inspector.threads, LoadState::Idle) {
            self.inspector.threads = LoadState::Loading;
        }
        let cached_mods: Option<Vec<ModuleInfo>> = match &self.inspector.modules {
            LoadState::Loaded(mods) if !mods.is_empty() => Some(mods.clone()),
            _ => None,
        };
        let prev_sample = self
            .inspector
            .prev_thread_sample
            .clone()
            .filter(|s| s.pid == pid);

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let resolved_mods = cached_mods
                        .or_else(|| enumerate_process_modules(pid).ok())
                        .unwrap_or_default();
                    let mods_slice =
                        (!resolved_mods.is_empty()).then_some(resolved_mods.as_slice());
                    enumerate_process_threads(pid, mods_slice, prev_sample.as_ref())
                })
                .await;

            let should_schedule_followup = this
                .update(cx, |app, cx| {
                    if app.inspector.threads_gen != req_gen {
                        return false;
                    }
                    match res {
                        Ok((threads, sample)) => {
                            app.inspector.threads = LoadState::Loaded(threads);
                            app.inspector.prev_thread_sample = Some(sample);
                        }
                        Err(e) => {
                            app.inspector.threads = map_sys_err(e);
                        }
                    }
                    cx.notify();
                    auto_followup
                        && !app.is_paused
                        && app.inspector.active_tab == InspectorTab::Threads
                })
                .unwrap_or(false);

            // Schedule a single 1-second delta pass so per-thread CPU% populates live automatically.
            if should_schedule_followup {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |app, cx| {
                    if app.inspector.threads_gen == req_gen
                        && app.inspector.active_tab == InspectorTab::Threads
                        && app.selected_process.is_some_and(|k| k.pid == pid)
                    {
                        app.load_inspector_threads(pid, false, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn load_inspector_modules(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_modules_gen();
        self.inspector.modules = LoadState::Loading;
        self.inspector.modules_sig_verifying = false;

        // Enumerate loaded modules only (populating any already-cached signatures); do NOT
        // automatically invoke `WinVerifyTrust` / `CryptCATAdmin` across 200+ DLLs on tab open,
        // which avoids pulling 10–15 MB of Windows `.cat` catalog index into Working Set until
        // the user explicitly clicks "Verify Signatures".
        cx.spawn(async move |this, cx| {
            let enum_res = cx
                .background_executor()
                .spawn(async move { enumerate_process_modules(pid) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.inspector.modules_gen != req_gen {
                    return;
                }
                match enum_res {
                    Ok(mods) => {
                        app.inspector.modules = LoadState::Loaded(mods);
                        app.inspector.modules_sig_verifying = false;
                    }
                    Err(e) => {
                        app.inspector.modules = map_sys_err(e);
                        app.inspector.modules_sig_verifying = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs on-demand Authenticode signature verification across all unverified loaded modules
    /// off the UI thread in small streaming batches.
    pub(crate) fn verify_inspector_module_signatures(&mut self, cx: &mut Context<Self>) {
        if self.inspector.modules_sig_verifying {
            return;
        }
        let pending_paths: Vec<(usize, PathBuf)> = match &self.inspector.modules {
            LoadState::Loaded(mods) => mods
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.signature, SignatureStatus::Pending))
                .map(|(i, m)| (i, m.path.clone()))
                .collect(),
            _ => return,
        };
        if pending_paths.is_empty() {
            return;
        }

        let req_gen = self.inspector.modules_gen;
        self.inspector.modules_sig_verifying = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (sig_tx, sig_rx) = flume::bounded::<Vec<(usize, SignatureStatus)>>(8);
            cx.background_executor()
                .spawn(async move {
                    let cache = global_signature_cache();
                    let mut batch = Vec::with_capacity(8);
                    for (idx, path) in pending_paths {
                        let status = cache.verify_or_cached(&path);
                        batch.push((idx, status));
                        if batch.len() >= 8 {
                            let to_send = std::mem::take(&mut batch);
                            if sig_tx.send(to_send).is_err() {
                                return;
                            }
                        }
                    }
                    if !batch.is_empty() {
                        let _ = sig_tx.send(batch);
                    }
                })
                .detach();

            while let Ok(batch) = sig_rx.recv_async().await {
                let keep_going = this
                    .update(cx, |app, cx| {
                        if app.inspector.modules_gen != req_gen {
                            return false;
                        }
                        if let LoadState::Loaded(ref mut mods) = app.inspector.modules {
                            for (idx, status) in batch {
                                if let Some(m) = mods.get_mut(idx) {
                                    m.signature = status;
                                }
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }

            let _ = this.update(cx, |app, cx| {
                if app.inspector.modules_gen == req_gen {
                    app.inspector.modules_sig_verifying = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_inspector_sockets(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_sockets_gen();
        self.inspector.sockets = LoadState::Loading;
        cx.spawn(async move |this, cx| {
            let sockets = cx
                .background_executor()
                .spawn(async move { enumerate_process_sockets(pid) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.inspector.sockets_gen != req_gen {
                    return;
                }
                app.inspector.sockets = LoadState::Loaded(sockets);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_inspector_handles(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_handles_gen();
        self.inspector.handles = LoadState::Loading;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { enumerate_process_handles(pid) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.inspector.handles_gen != req_gen {
                    return;
                }
                app.inspector.handles = map_sys_result(res);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_inspector_memory(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_memory_gen();
        self.inspector.memory_map = LoadState::Loading;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { inspect_memory_map(pid) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.inspector.memory_gen != req_gen {
                    return;
                }
                app.inspector.memory_map = map_sys_result(res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Selects `pid` on the Processes tab, ensures its row is visible (clearing active search
    /// filter, expanding its group / tree ancestors, and scrolling it into view), and opens the
    /// Deep Process Inspector directly on the Handles tab.
    pub(crate) fn inspect_pid_handles(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Pull latest snapshot if `pid` isn't in our current snapshot yet (e.g. just spawned).
        if !self.snapshot.processes.iter().any(|p| p.pid == pid) {
            self.snapshot = self.poller.snapshot();
        }

        // Validate that `pid` is still alive BEFORE mutating active tab / inspector / handles
        // state, so clicking Inspect on an already-exited locker never wipes the current view.
        let Some(proc_info) = self
            .snapshot
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .cloned()
        else {
            let msg = format!(
                "{}: PID {pid}",
                tr(self.prefs.language).notif_process_exited
            );
            self.notify_error(msg, window, cx);
            return;
        };

        self.active_tab = ActiveTab::Processes;
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if !self.prefs.show_process_inspector {
            self.prefs.show_process_inspector = true;
            self.prefs.save();
        }
        self.inspector.active_tab = InspectorTab::Handles;
        // Force a fresh handle scan even when the target PID was already selected earlier.
        self.inspector.handles = LoadState::Idle;

        let key = proc_info.key();

        // Clear any active search filter so the inspected process is guaranteed visible.
        if !self.search_query.is_empty() {
            self.search_query = SharedString::default();
            self.port_search_cache = None;
            self.search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }

        // Expand its canonical executable group in Grouped mode (matching `build_grouped_view`'s
        // `exe_path`-or-`name` key) and cancel any mid-collapse animation so child rows appear immediately.
        let group_key = process_group_key(&proc_info);
        self.expanded_groups.insert(group_key.clone());
        self.group_anims.remove(&group_key);

        // Expand any collapsed tree ancestors in Tree mode.
        let mut cursor_ppid = proc_info.parent_pid;
        let mut hops = 0usize;
        while cursor_ppid != 0 && hops < 64 {
            hops += 1;
            if let Some(parent) = self
                .snapshot
                .processes
                .iter()
                .find(|p| p.pid == cursor_ppid)
            {
                self.collapsed_tree_nodes.remove(&parent.key());
                if parent.parent_pid == cursor_ppid {
                    break;
                }
                cursor_ppid = parent.parent_pid;
            } else {
                break;
            }
        }

        self.pinned_anchor = None;
        self.projected_dirty = true;
        self.ensure_projected();

        let target = PinnedTarget::Process(key);
        let row_idx =
            find_target_row_index(&self.projected.rows, &self.snapshot.processes, &target);
        self.select_process_row(Some(key), Some(pid), None, row_idx, cx);
        if let Some(idx) = row_idx {
            self.scroll_handle
                .scroll_to_item(idx, gpui::ScrollStrategy::Center);
        }
        cx.notify();
    }

    // --- Thread Control Actions (off-UI) ---

    fn run_thread_action<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(ok_msg) => {
                        app.notify_info(ok_msg, window, cx);
                        app.refresh_active_inspector_tab(cx);
                    }
                    Err(err_msg) => {
                        app.notify_error(format!("{label}: {err_msg}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_suspend_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_suspended;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_suspend),
            move || {
                suspend_thread(tid)
                    .map(|_| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_resume_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_resumed;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_resume),
            move || {
                resume_thread(tid)
                    .map(|_| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_terminate_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_terminated;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_terminate),
            move || {
                terminate_thread(tid)
                    .map(|()| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    // --- "Who locks this file?" Dialog & Background Scanner ---

    pub(crate) fn open_file_lock_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let placeholder = tr(self.prefs.language).dlg_file_lock_placeholder;
        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let state_entity = cx.new(|_| FileLockFinderState::default());
        self.active_file_lock_state = Some(state_entity.clone());
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;

        let state_for_enter = state_entity.clone();
        self.file_lock_sub = Some(cx.subscribe_in(
            &path_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let st = state_for_enter.read(cx);
                    if st.scanning || st.closed {
                        return;
                    }
                    let raw = input.read(cx).value().to_string();
                    this.run_file_lock_scan(raw, state_for_enter.clone(), window, cx);
                }
            },
        ));

        views::inspector::show_file_lock_dialog(
            app_entity,
            path_input.clone(),
            state_entity,
            palette,
            lang,
            window,
            cx,
        );
        path_input.update(cx, |inp, cx| inp.focus(window, cx));
        window.refresh();
    }

    /// Terminates (or safely restarts `explorer.exe`) a locking process off-UI and, ONLY if the
    /// termination succeeded and the File Lock dialog is still open, waits briefly for handles to
    /// release and re-runs the scan cleanly without racing the kill operation.
    pub(crate) fn kill_file_locker_and_rescan(
        &mut self,
        pid: u32,
        name: String,
        raw_path: String,
        state_entity: Entity<FileLockFinderState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_exp = is_windows_explorer(&name);
        let s = tr(self.prefs.language);
        let label = if is_exp {
            s.restart_explorer.to_string()
        } else {
            format!("{} {name}", s.end_task)
        };
        let ok_msg = if is_exp {
            s.notif_explorer_restarted.to_string()
        } else {
            format!("{}: {name} (PID {pid})", s.notif_terminated)
        };
        let window_handle = window.window_handle();
        let settle_delay = if is_exp {
            Duration::from_millis(600)
        } else {
            Duration::from_millis(200)
        };
        let use_service = self.service_connected;

        cx.spawn(async move |this, cx| {
            let (outcome, service_dropped): (Result<String, String>, bool) = cx
                .background_executor()
                .spawn(async move {
                    if is_exp {
                        (
                            restart_explorer(pid)
                                .map(|()| ok_msg)
                                .map_err(|e| e.to_string()),
                            false,
                        )
                    } else {
                        let (res, dropped) = retry_via_service(
                            use_service,
                            || kill_process(pid),
                            |client| client.terminate_process(pid, false),
                        );
                        (res.map(|()| ok_msg).map_err(|e| e.to_string()), dropped)
                    }
                })
                .await;

            let succeeded = cx
                .update_window(window_handle, |_, window, cx| {
                    let ok = outcome.is_ok();
                    let _ = this.update(cx, |app, cx| {
                        if service_dropped {
                            app.service_connected = false;
                            cx.notify();
                        }
                        match outcome {
                            Ok(msg) => {
                                app.poller.refresh_now();
                                app.notify_info(msg, window, cx);
                            }
                            Err(err) => {
                                app.notify_error(format!("{label}: {err}"), window, cx);
                            }
                        }
                    });
                    ok && !state_entity.read(cx).closed
                })
                .unwrap_or(false);

            if !succeeded {
                return;
            }

            cx.background_executor().timer(settle_delay).await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                if state_entity.read(cx).closed {
                    return;
                }
                let _ = this.update(cx, |app, cx| {
                    app.run_file_lock_scan(raw_path, state_entity, window, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn run_file_lock_scan(
        &mut self,
        raw_path: String,
        state_entity: Entity<FileLockFinderState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if state_entity.read(cx).closed {
            return;
        }
        let trimmed = raw_path.trim().trim_matches('"').trim().to_string();
        if trimmed.is_empty() {
            state_entity.update(cx, |st, cx| {
                st.scan_gen = st.scan_gen.wrapping_add(1);
                st.scanning = false;
                st.results = None;
                st.error = Some(
                    tr(self.prefs.language)
                        .dlg_file_lock_placeholder
                        .to_string(),
                );
                cx.notify();
            });
            window.refresh();
            return;
        }

        let req_gen = state_entity.update(cx, |st, cx| {
            st.scan_gen = st.scan_gen.wrapping_add(1);
            st.scanning = true;
            st.error = None;
            cx.notify();
            st.scan_gen
        });
        window.refresh();

        let window_handle = window.window_handle();
        let path_buf = PathBuf::from(trimmed);
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { find_file_lockers(&path_buf) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                state_entity.update(cx, |st, cx| {
                    if st.closed || st.scan_gen != req_gen {
                        return;
                    }
                    st.scanning = false;
                    match outcome {
                        Ok(list) => {
                            st.results = Some(list);
                            st.error = None;
                        }
                        Err(e) => {
                            st.results = None;
                            st.error = Some(e.to_string());
                        }
                    }
                    cx.notify();
                });
                let _ = this.update(cx, |_, cx| cx.notify());
                window.refresh();
            });
        })
        .detach();
    }

    pub(crate) fn set_keep_selected_in_place(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.prefs.keep_selected_in_place == keep {
            return;
        }
        self.prefs.keep_selected_in_place = keep;
        self.prefs.save();
        if keep {
            let target = self
                .selected_group_key
                .clone()
                .map(PinnedTarget::Group)
                .or_else(|| self.selected_process.map(PinnedTarget::Process));
            if let Some(t) = target
                && let Some(idx) =
                    find_target_row_index(&self.projected.rows, &self.snapshot.processes, &t)
            {
                self.pinned_anchor = Some((t, idx));
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn set_group_by_type(&mut self, group_by_type: bool, cx: &mut Context<Self>) {
        if self.prefs.group_by_type == group_by_type
            && self.effective_group_by_type() == group_by_type
        {
            return;
        }
        self.prefs.group_by_type = group_by_type;
        self.prefs.save();
        self.group_by_type_override = Some(group_by_type);
        self.pinned_anchor = None;
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_toolbar_group_by_type(&mut self, cx: &mut Context<Self>) {
        let next = !self.effective_group_by_type();
        self.set_group_by_type(next, cx);
    }

    pub(crate) fn set_less_details(&mut self, less: bool, cx: &mut Context<Self>) {
        if self.prefs.less_details == less {
            return;
        }
        self.cancel_all_smooth_scrolls();
        self.prefs.less_details = less;
        if less {
            self.active_tab = ActiveTab::Processes;
        }
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_always_on_top(
        &mut self,
        topmost: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.always_on_top == topmost {
            return;
        }
        match set_current_process_windows_topmost(topmost) {
            Ok(()) => {
                self.prefs.always_on_top = topmost;
                self.prefs.save();
                self.sync_tray_menu();
                cx.notify();
            }
            Err(err) => {
                self.notify_error(err.to_string(), window, cx);
            }
        }
    }

    pub(crate) fn set_quick_filter(&mut self, filter: ProcessQuickFilter, cx: &mut Context<Self>) {
        if self.quick_filter == filter {
            return;
        }
        self.quick_filter = filter;
        self.pinned_anchor = None;
        self.projected_dirty = true;
        self.reset_process_scroll_to_top();
        cx.notify();
    }

    pub(crate) fn toggle_column_visibility(
        &mut self,
        col: ToggleableColumn,
        cx: &mut Context<Self>,
    ) {
        match col {
            ToggleableColumn::Pid => {
                self.prefs.visible_columns.pid = !self.prefs.visible_columns.pid
            }
            ToggleableColumn::Status => {
                self.prefs.visible_columns.status = !self.prefs.visible_columns.status
            }
            ToggleableColumn::Cpu => {
                self.prefs.visible_columns.cpu = !self.prefs.visible_columns.cpu
            }
            ToggleableColumn::Memory => {
                self.prefs.visible_columns.memory = !self.prefs.visible_columns.memory
            }
            ToggleableColumn::Disk => {
                self.prefs.visible_columns.disk = !self.prefs.visible_columns.disk
            }
            ToggleableColumn::Gpu => {
                self.prefs.visible_columns.gpu = !self.prefs.visible_columns.gpu
            }
            ToggleableColumn::Threads => {
                self.prefs.visible_columns.threads = !self.prefs.visible_columns.threads
            }
        }
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn reset_column_visibility(&mut self, cx: &mut Context<Self>) {
        self.prefs.visible_columns = ProcessColumnVisibility::default();
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_show_tray_icon(
        &mut self,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.show_tray_icon == enabled {
            return;
        }
        self.prefs.show_tray_icon = enabled;
        self.prefs.save();
        self.sync_tray_controller(window, cx);
        cx.notify();
    }

    pub(crate) fn set_minimize_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.minimize_to_tray == enabled {
            return;
        }
        self.prefs.minimize_to_tray = enabled;
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_highlight_process_lifecycle(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.highlight_process_lifecycle == enabled {
            return;
        }
        self.prefs.highlight_process_lifecycle = enabled;
        if !enabled {
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
            self.projected_dirty = true;
        }
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_remember_window_geometry(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.remember_window_geometry == enabled {
            return;
        }
        self.prefs.remember_window_geometry = enabled;
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn save_session_state(&mut self, window: &Window) {
        if !self.prefs.remember_window_geometry {
            return;
        }
        if !is_current_process_main_window_iconic() {
            let wb = window.window_bounds();
            let (b, maximized) = match wb {
                WindowBounds::Windowed(b) => (b, false),
                WindowBounds::Maximized(b) => (b, true),
                WindowBounds::Fullscreen(b) => (b, window.is_maximized()),
            };
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            if w >= 400.0 && h >= 250.0 {
                self.prefs.window_geometry = Some(SavedWindowGeometry {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: w,
                    height: h,
                    maximized,
                });
            }
        }
        self.prefs.last_tab_slug = Some(self.active_tab.cli_slug().to_string());
        self.prefs.last_view_mode = Some(self.view_mode.slug().to_string());
        self.prefs.save();
    }

    pub(crate) fn toggle_always_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.prefs.always_on_top;
        self.set_always_on_top(next, window, cx);
    }

    pub(crate) fn set_sort(&mut self, col: UiSortColumn, cx: &mut Context<Self>) {
        if self.sort_column == col {
            self.sort_direction = match self.sort_direction {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => SortDirection::Ascending,
            };
        } else {
            self.sort_column = col;
            self.sort_direction = match col {
                UiSortColumn::Core(ProcessSortColumn::Name | ProcessSortColumn::Pid) => {
                    SortDirection::Ascending
                }
                _ => SortDirection::Descending,
            };
        }
        self.pinned_anchor = None;
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn set_app_history_sort(&mut self, col: AppHistorySort, cx: &mut Context<Self>) {
        let (cur_col, cur_dir) = self.app_history_sort;
        if cur_col == col {
            self.app_history_sort = (
                col,
                match cur_dir {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            );
        } else {
            let dir = match col {
                AppHistorySort::Name => SortDirection::Ascending,
                _ => SortDirection::Descending,
            };
            self.app_history_sort = (col, dir);
        }
        cx.notify();
    }

    pub(crate) fn set_details_sort(&mut self, col: DetailsSort, cx: &mut Context<Self>) {
        let (cur_col, cur_dir) = self.details_sort;
        if cur_col == col {
            self.details_sort = (
                col,
                match cur_dir {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            );
        } else {
            let dir = match col {
                DetailsSort::Name | DetailsSort::Pid | DetailsSort::Status | DetailsSort::User => {
                    SortDirection::Ascending
                }
                _ => SortDirection::Descending,
            };
            self.details_sort = (col, dir);
        }
        cx.notify();
    }

    pub(crate) fn set_view_mode(
        &mut self,
        mode: ProcessViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleared_search = !self.search_query.is_empty();
        if cleared_search {
            self.search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search_query = SharedString::default();
            self.port_search_cache = None;
        }
        if self.view_mode != mode || cleared_search {
            self.view_mode = mode;
            self.pinned_anchor = None;
            self.projected_dirty = true;
            self.reset_process_scroll_to_top();
            cx.notify();
        }
    }

    pub(crate) fn toggle_group_expanded(&mut self, group_key: String, cx: &mut Context<Self>) {
        let now_expanded = if self.expanded_groups.remove(&group_key) {
            false
        } else {
            self.expanded_groups.insert(group_key.clone());
            true
        };
        let target = if now_expanded { 1.0 } else { 0.0 };
        let start = self
            .group_anims
            .get(&group_key)
            .map(ScalarAnim::value)
            .unwrap_or(if now_expanded { 0.0 } else { 1.0 });
        self.group_anims.insert(
            group_key.clone(),
            ScalarAnim::between(start, target, MOTION_DURATION_MS),
        );
        // Preserve `pinned_anchor` when expanding/collapsing the currently selected group so it
        // does not jump out from under the cursor! Only drop the pin if another group shifted above it.
        if let Some((PinnedTarget::Group(gk), _)) = &self.pinned_anchor {
            if gk != &group_key {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_tree_node(&mut self, key: ProcessKey, cx: &mut Context<Self>) {
        if !self.collapsed_tree_nodes.remove(&key) {
            self.collapsed_tree_nodes.insert(key);
        }
        if let Some((PinnedTarget::Process(pk), _)) = &self.pinned_anchor {
            if *pk != key {
                self.pinned_anchor = None;
            }
        } else {
            self.pinned_anchor = None;
        }
        self.projected_dirty = true;
        cx.notify();
    }

    // --- Startup & Services background loaders ---

    pub(crate) fn refresh_startup_entries(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move { enumerate_startup_entries() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.startup_entries = Some(entries);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn action_toggle_startup(
        &mut self,
        entry: StartupEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = !entry.enabled;
        let name = entry.name.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    set_startup_enabled(&entry, target)?;
                    Ok::<Vec<StartupEntry>, sys_core::SysError>(enumerate_startup_entries())
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(entries) => {
                        app.startup_entries = Some(entries);
                        let st = if target {
                            tr(app.prefs.language).startup_enabled
                        } else {
                            tr(app.prefs.language).startup_disabled
                        };
                        app.notify_info(format!("{name}: {st}"), window, cx);
                        cx.notify();
                    }
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn refresh_services_list(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { enumerate_services() })
                .await;
            if let Ok(list) = result {
                let _ = this.update(cx, |app, cx| {
                    app.services_list = Some(list);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn run_service_action<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let msg = action()?;
                    let refreshed = enumerate_services().ok();
                    Ok::<(String, Option<Vec<ServiceInfo>>), String>((msg, refreshed))
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok((msg, list)) => {
                        if let Some(svcs) = list {
                            app.services_list = Some(svcs);
                        }
                        app.poller.refresh_now();
                        app.notify_info(msg, window, cx);
                        cx.notify();
                    }
                    Err(e) => {
                        app.notify_error(format!("{label}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_start_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_started;
        self.run_service_action(
            format!("{} {name}", s.services_start),
            move || {
                start_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_stop_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_stopped;
        self.run_service_action(
            format!("{} {name}", s.services_stop),
            move || {
                stop_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_restart_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_restarted;
        self.run_service_action(
            format!("{} {name}", s.services_restart),
            move || {
                restart_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn jump_to_details_pid(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_tab = ActiveTab::Details;
        self.extra_search_clear_pending = false;
        let pid_str = pid.to_string();
        self.extra_search_input
            .update(cx, |inp, cx| inp.set_value(pid_str.clone(), window, cx));
        self.extra_search_query = pid_str.into();
        if let Some(proc) = self.snapshot.processes.iter().find(|p| p.pid == pid) {
            self.select_process_row(Some(proc.key()), Some(pid), None, None, cx);
        }
        cx.notify();
    }

    // --- Notifications & Process Actions ---

    pub(crate) fn notify_info(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Success),
            cx,
        );
        window.refresh();
    }

    pub(crate) fn notify_subtle_info(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Info),
            cx,
        );
        window.refresh();
    }

    pub(crate) fn notify_error(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Error),
            cx,
        );
        window.refresh();
    }

    /// Runs a blocking Win32 action on the background executor and reports via Notification.
    pub(crate) fn run_process_action<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        self.run_process_action_checked(label, move || (action(), false), window, cx);
    }

    /// Runs a blocking Win32 action (with optional helper-service fallback) on the background
    /// executor, marking `service_connected = false` if the helper pipe became unreachable.
    fn run_process_action_checked<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> (Result<String, String>, bool) + Send + 'static,
    {
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (outcome, service_dropped) = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    if service_dropped {
                        app.service_connected = false;
                        cx.notify();
                    }
                    match outcome {
                        Ok(ok_msg) => {
                            app.poller.refresh_now();
                            app.notify_info(ok_msg, window, cx);
                        }
                        Err(err_msg) => {
                            app.notify_error(format!("{label}: {err_msg}"), window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_kill(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_terminated;
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} {name}", s.end_task),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || kill_process(pid),
                    |client| client.terminate_process(pid, false),
                );
                (
                    res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_restart_explorer(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let msg = s.notif_explorer_restarted;
        self.run_process_action(
            s.restart_explorer.to_string(),
            move || {
                restart_explorer(pid)
                    .map(|()| msg.to_string())
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_kill_tree(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_tree_terminated;
        let denied_word = s.notif_tree_denied_suffix;
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} ({name})", s.ctx_end_tree),
            move || {
                let mut service_dropped = false;
                let res = match kill_process_tree(pid) {
                    Ok(mut report) => {
                        if use_service && !report.failed.is_empty() {
                            let client = ServiceClient::new();
                            if report.terminated.is_empty() {
                                match client.terminate_process(pid, true) {
                                    Ok(()) => {
                                        let count = report.failed.len().max(1);
                                        return (
                                            Ok(format!("{ok_prefix}: {name} ({count})")),
                                            false,
                                        );
                                    }
                                    Err(svc_err) if is_service_transport_error(&svc_err) => {
                                        service_dropped = true;
                                    }
                                    Err(svc_err) => {
                                        return (Err(svc_err.to_string()), false);
                                    }
                                }
                            } else {
                                let prev_failed = std::mem::take(&mut report.failed);
                                for (failed_pid, prev_err) in prev_failed {
                                    if service_dropped {
                                        report.failed.push((failed_pid, prev_err));
                                        continue;
                                    }
                                    match client.terminate_process(failed_pid, false) {
                                        Ok(()) => report.terminated.push(failed_pid),
                                        Err(svc_err) if is_service_transport_error(&svc_err) => {
                                            service_dropped = true;
                                            report.failed.push((failed_pid, prev_err));
                                        }
                                        Err(svc_err) => {
                                            report.failed.push((failed_pid, svc_err.to_string()));
                                        }
                                    }
                                }
                            }
                        }

                        if report.failed.is_empty() {
                            Ok(format!("{ok_prefix}: {name} ({})", report.terminated.len()))
                        } else {
                            Ok(format!(
                                "{ok_prefix}: {name} ({}, {} {denied_word})",
                                report.terminated.len(),
                                report.failed.len()
                            ))
                        }
                    }
                    Err(err) if use_service && err.is_access_denied() => {
                        match ServiceClient::new().terminate_process(pid, true) {
                            Ok(()) => Ok(format!("{ok_prefix}: {name}")),
                            Err(svc_err) if is_service_transport_error(&svc_err) => {
                                service_dropped = true;
                                Err(err.to_string())
                            }
                            Err(svc_err) => Err(svc_err.to_string()),
                        }
                    }
                    Err(err) => Err(err.to_string()),
                };
                (res, service_dropped)
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_toggle_suspend(
        &mut self,
        pid: u32,
        name: String,
        is_suspended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let use_service = self.service_connected;
        if is_suspended {
            let ok_prefix = s.notif_resumed;
            self.run_process_action_checked(
                format!("{} {name}", s.resume),
                move || {
                    let (res, dropped) = retry_via_service(
                        use_service,
                        || resume_process(pid),
                        |client| client.resume_process(pid),
                    );
                    (
                        res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                            .map_err(|e| e.to_string()),
                        dropped,
                    )
                },
                window,
                cx,
            );
        } else {
            let ok_prefix = s.notif_suspended;
            self.run_process_action_checked(
                format!("{} {name}", s.pause),
                move || {
                    let (res, dropped) = retry_via_service(
                        use_service,
                        || suspend_process(pid),
                        |client| client.suspend_process(pid),
                    );
                    (
                        res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                            .map_err(|e| e.to_string()),
                        dropped,
                    )
                },
                window,
                cx,
            );
        }
    }

    pub(crate) fn action_toggle_eco(
        &mut self,
        pid: u32,
        name: String,
        currently_eco: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = !currently_eco;
        let s = tr(self.prefs.language);
        let ok_prefix = if target {
            s.notif_eco_enabled
        } else {
            s.notif_eco_disabled
        };
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("EcoQoS ({name})"),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || set_efficiency_mode(pid, target),
                    |client| client.set_eco_qos(pid, target),
                );
                (
                    res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_set_priority(
        &mut self,
        pid: u32,
        name: String,
        priority: ProcessPriority,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let lbl = priority_label_i18n(priority, self.prefs.language);
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} ({name})", s.col_priority),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || set_priority(pid, priority),
                    |client| client.set_priority(pid, priority),
                );
                (
                    res.map(|()| format!("{name} (PID {pid}) → {lbl}"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_open_location(
        &mut self,
        path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let Some(path) = path else {
            self.notify_error(format!("{}: {name}", s.notif_path_unavailable), window, cx);
            return;
        };
        self.run_process_action(
            format!("{} ({name})", s.ctx_open_location),
            move || {
                open_file_location(&path)
                    .map(|()| format!("{}", path.display()))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    /// Exports an on-demand Windows `.dmp` minidump (`DumpKind::Mini` or `DumpKind::Full`)
    /// completely off the UI thread via `dbghelp.dll`, reporting progress and saved path/size.
    pub(crate) fn action_create_dump(
        &mut self,
        pid: u32,
        name: String,
        kind: DumpKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        if !can_dump_process(pid) {
            self.notify_error(
                format!("{}: {name} (PID {pid})", s.notif_dump_failed),
                window,
                cx,
            );
            return;
        }
        self.notify_subtle_info(
            format!("{}: {name} (PID {pid})", s.notif_dump_starting),
            window,
            cx,
        );
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let out_path = default_dump_path(&name, pid, kind);
                    write_process_minidump(pid, &out_path, kind)
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let s = tr(app.prefs.language);
                    match outcome {
                        Ok(res) => {
                            app.notify_info(
                                format!(
                                    "{}: {} ({})",
                                    s.notif_dump_saved,
                                    res.path.display(),
                                    format_bytes(res.bytes_written)
                                ),
                                window,
                                cx,
                            );
                        }
                        Err(err) => {
                            app.notify_error(format!("{}: {err}", s.notif_dump_failed), window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_run_task_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let placeholder = tr(self.prefs.language).dlg_run_placeholder;
        let cmd_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let state_entity = cx.new(|_| RunTaskDialogState::default());
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;

        // Pressing Enter inside the Run New Task input submits immediately (matching Task Manager),
        // guarded by `try_claim_submit()` so `Dialog`'s own `Confirm` action cannot double-launch.
        let state_for_enter = state_entity.clone();
        self.run_task_sub = Some(cx.subscribe_in(
            &cmd_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let cmd = input.read(cx).value().to_string();
                    if !cmd.trim().is_empty() {
                        let (claimed, elevated) = state_for_enter
                            .update(cx, |st, _| (st.try_claim_submit(), st.elevated));
                        if claimed {
                            window.close_dialog(cx);
                            this.action_run_new_task(cmd, elevated, window, cx);
                        }
                    }
                }
            },
        ));

        views::processes::show_run_task_dialog(
            app_entity,
            cmd_input.clone(),
            state_entity,
            palette,
            lang,
            window,
            cx,
        );
        cmd_input.update(cx, |inp, cx| inp.focus(window, cx));
        window.refresh();
    }

    pub(crate) fn action_run_new_task(
        &mut self,
        command_line: String,
        elevated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefix = tr(self.prefs.language).notif_task_launched;
        let display_cmd = command_line.trim().to_string();
        self.run_process_action(
            display_cmd.clone(),
            move || {
                run_new_task(&command_line, elevated)
                    .map(|()| format!("{prefix}: {display_cmd}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_launch_native_taskmgr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ok_msg = tr(self.prefs.language).notif_native_taskmgr_opened;
        self.run_process_action(
            "taskmgr.exe".to_string(),
            move || {
                launch_native_taskmgr()
                    .map(|()| ok_msg.to_string())
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    /// Prompts for UAC elevation off the UI thread and hands off the single-instance lock
    /// cleanly to the newly spawned elevated `rustmgr` instance.
    ///
    /// If the user cancels UAC (`ERROR_CANCELLED`) or the launch fails, the current non-elevated
    /// window and its `SingleInstanceGuard` stay completely intact.
    pub(crate) fn action_restart_as_admin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_elevated {
            let msg = tr(self.prefs.language).notif_uac_already_elevated;
            self.notify_subtle_info(msg, window, cx);
            return;
        }
        if self.elevation_in_progress {
            return;
        }

        self.elevation_in_progress = true;
        self.prefs.save();
        cx.notify();

        let launch_args = build_elevation_relaunch_args(self.active_tab, self.allow_multiple);
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { relaunch_current_exe_elevated(&launch_args) })
                .await;

            match outcome {
                Ok(ElevationOutcome::Launched) => {
                    // Release our SingleInstanceGuard off-UI BEFORE quitting so the elevated
                    // replacement waiting in `acquire_with_handoff` claims primary ownership cleanly.
                    let guard_to_drop = this
                        .update(cx, |app, _| app.single_instance.take())
                        .ok()
                        .flatten();
                    if let Some(guard) = guard_to_drop {
                        cx.background_executor()
                            .spawn(async move {
                                drop(guard);
                            })
                            .await;
                    }

                    let _ = cx.update_window(window_handle, |_, window, _| {
                        window.remove_window();
                    });
                    let _ = cx.update(|cx| cx.quit());
                }
                Ok(ElevationOutcome::Cancelled) => {
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            let msg = tr(app.prefs.language).notif_uac_cancelled;
                            app.notify_subtle_info(msg, window, cx);
                            cx.notify();
                        });
                    });
                }
                Ok(ElevationOutcome::AlreadyElevated) => {
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            app.is_elevated = true;
                            window.set_window_title(&window_title_for_elevation(
                                true,
                                app.prefs.language,
                            ));
                            let msg = tr(app.prefs.language).notif_uac_already_elevated;
                            app.notify_subtle_info(msg, window, cx);
                            cx.notify();
                        });
                    });
                }
                Err(err) => {
                    let err_str = err.to_string();
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            let prefix = tr(app.prefs.language).notif_uac_failed;
                            app.notify_error(format!("{prefix}: {err_str}"), window, cx);
                            cx.notify();
                        });
                    });
                }
            }
        })
        .detach();
    }

    // --- Phase 4: System Integration (IFEO Replacement & Optional Helper Service) ---

    /// Applies a fresh off-UI System Integration status snapshot and re-loads any
    /// `AccessDenied` inspector overview cards automatically when the helper service connects.
    fn apply_system_integration_snapshot(
        &mut self,
        snap: SystemIntegrationSnapshot,
        cx: &mut Context<Self>,
    ) {
        let became_connected = !self.service_connected && snap.service_connected;
        self.ifeo_status = Some(snap.ifeo);
        self.helper_service_info = Some(snap.service_info);
        self.service_connected = snap.service_connected;

        if became_connected
            && self.prefs.show_process_inspector
            && let Some(sel) = self.selected_process
            && (matches!(self.inspector.peb, LoadState::AccessDenied)
                || matches!(self.inspector.token, LoadState::AccessDenied))
        {
            self.load_inspector_overview(sel.pid, cx);
        }
    }

    /// Queries IFEO registry status, `rustmgr-svc` SCM/binary status, and Named Pipe
    /// connectivity off the UI thread, discarding stale overlapping probes.
    pub(crate) fn refresh_system_integration_status(&mut self, cx: &mut Context<Self>) {
        self.system_integration_gen = self.system_integration_gen.wrapping_add(1);
        let req_gen = self.system_integration_gen;
        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { query_system_integration_snapshot() })
                .await;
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

    /// Jumps straight to `Settings -> System` and refreshes IFEO/service status.
    pub(crate) fn open_system_integration_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_category = SettingsCategory::System;
        if self.active_tab == ActiveTab::Settings {
            self.refresh_system_integration_status(cx);
            cx.notify();
        } else {
            self.set_active_tab(ActiveTab::Settings, cx);
        }
    }

    /// Enables reversible IFEO Task Manager replacement (`HKLM\...\taskmgr.exe\Debugger`).
    ///
    /// Routing order (100% off-UI):
    /// 1. Direct registry write when already running elevated.
    /// 2. UAC-free Named Pipe IPC via `rustmgr-svc` when connected.
    /// 3. Elevated headless CLI trampoline (`rustmgr.exe --enable-ifeo --no-shift-bypass`)
    ///    followed by bounded background status polling.
    pub(crate) fn action_enable_ifeo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let use_service = self.service_connected;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if elevated {
                        return match std::env::current_exe()
                            .map_err(sys_core::SysError::from)
                            .and_then(|exe| enable_ifeo(&exe))
                        {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    if use_service {
                        match ServiceClient::new().enable_ifeo() {
                            Ok(()) => {
                                return IntegrationActionOutcome::Completed(
                                    query_system_integration_snapshot(),
                                );
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                // Service disappeared mid-flight; fall back cleanly to elevated trampoline.
                            }
                            Err(err) => {
                                return IntegrationActionOutcome::Failed {
                                    message: err.to_string(),
                                    snapshot: query_system_integration_snapshot(),
                                };
                            }
                        }
                    }

                    let trampoline_args =
                        vec![ENABLE_IFEO_ARG.to_string(), NO_SHIFT_BYPASS_ARG.to_string()];
                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match std::env::current_exe()
                            .map_err(sys_core::SysError::from)
                            .and_then(|exe| enable_ifeo(&exe))
                        {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let final_outcome = match outcome {
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for _ in 0..12 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let done = snap.ifeo.is_enabled_self();
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if snap.ifeo.is_enabled_self() {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_info(s.notif_ifeo_enabled, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_ifeo_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched
                        | IntegrationActionOutcome::MissingServiceBinary => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Disables IFEO Task Manager replacement. When `force` is `false`, only removes IFEO
    /// when it points to this `rustmgr.exe`; when `force` is `true`, clears any debugger entry.
    pub(crate) fn action_disable_ifeo(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let use_service = self.service_connected;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let run_direct = || {
                        if force {
                            disable_ifeo(None).map(|_| ())
                        } else {
                            std::env::current_exe()
                                .map_err(sys_core::SysError::from)
                                .and_then(|exe| disable_ifeo(Some(&exe)).map(|_| ()))
                        }
                    };

                    if elevated {
                        return match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    if use_service {
                        match ServiceClient::new().disable_ifeo(force) {
                            Ok(()) => {
                                return IntegrationActionOutcome::Completed(
                                    query_system_integration_snapshot(),
                                );
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                // Service disconnected; fall through cleanly to elevated trampoline.
                            }
                            Err(err) => {
                                return IntegrationActionOutcome::Failed {
                                    message: err.to_string(),
                                    snapshot: query_system_integration_snapshot(),
                                };
                            }
                        }
                    }

                    let mut trampoline_args = vec![DISABLE_IFEO_ARG.to_string()];
                    if force {
                        trampoline_args.push(FORCE_ARG.to_string());
                    }
                    trampoline_args.push(NO_SHIFT_BYPASS_ARG.to_string());

                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let is_disabled_target = |ifeo: &IfeoStatus| {
                if force {
                    !ifeo.is_active()
                } else {
                    !ifeo.is_enabled_self()
                }
            };

            let final_outcome = match outcome {
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for _ in 0..12 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let done = is_disabled_target(&snap.ifeo);
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if is_disabled_target(&snap.ifeo) {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_info(s.notif_ifeo_disabled, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_ifeo_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched
                        | IntegrationActionOutcome::MissingServiceBinary => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Installs, starts, stops, or uninstalls the optional `rustmgr-svc` helper service off-UI,
    /// calling Windows SCM directly when elevated or invoking the corresponding elevated CLI
    /// trampoline (`--install-service` / `--start-service` / `--stop-service` / `--uninstall-service`)
    /// when running non-elevated.
    pub(crate) fn action_helper_service(
        &mut self,
        op: HelperServiceOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let resolve_svc_binary = || -> Option<PathBuf> {
                        let exe = std::env::current_exe().ok()?;
                        let svc = service_ipc::helper_service_exe_path(&exe)?;
                        svc.is_file().then_some(svc)
                    };

                    if op == HelperServiceOp::InstallAndStart && resolve_svc_binary().is_none() {
                        return IntegrationActionOutcome::MissingServiceBinary;
                    }

                    let run_direct = || -> sys_core::Result<()> {
                        match op {
                            HelperServiceOp::InstallAndStart => {
                                let svc_exe = resolve_svc_binary().ok_or_else(|| {
                                    sys_core::SysError::NotFound {
                                        context: "sibling rustmgr-svc.exe not found".to_string(),
                                    }
                                })?;
                                service_ipc::install_and_start_service(&svc_exe)
                            }
                            HelperServiceOp::Start => service_ipc::start_service(),
                            HelperServiceOp::Stop => service_ipc::stop_service(),
                            HelperServiceOp::Uninstall => service_ipc::uninstall_service(),
                        }
                    };

                    if elevated {
                        return match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    let flag = match op {
                        HelperServiceOp::InstallAndStart => INSTALL_SERVICE_ARG,
                        HelperServiceOp::Start => START_SERVICE_ARG,
                        HelperServiceOp::Stop => STOP_SERVICE_ARG,
                        HelperServiceOp::Uninstall => UNINSTALL_SERVICE_ARG,
                    };
                    let trampoline_args = vec![flag.to_string(), NO_SHIFT_BYPASS_ARG.to_string()];

                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let matches_target = |snap: &SystemIntegrationSnapshot, require_pipe: bool| match op {
                HelperServiceOp::InstallAndStart | HelperServiceOp::Start => {
                    snap.service_info.state == HelperServiceState::Running
                        && (!require_pipe || snap.service_connected)
                }
                HelperServiceOp::Stop => {
                    snap.service_info.state == HelperServiceState::Stopped
                        && !snap.service_connected
                }
                HelperServiceOp::Uninstall => {
                    snap.service_info.state == HelperServiceState::NotInstalled
                        && !snap.service_connected
                }
            };

            let final_outcome = match outcome {
                IntegrationActionOutcome::Completed(mut snap) => {
                    // When starting directly as Admin, give the Named Pipe server a brief moment
                    // to bind so the TitleBar `Service` indicator updates immediately.
                    if matches!(
                        op,
                        HelperServiceOp::InstallAndStart | HelperServiceOp::Start
                    ) && !snap.service_connected
                    {
                        for _ in 0..5 {
                            cx.background_executor()
                                .timer(Duration::from_millis(200))
                                .await;
                            snap = cx
                                .background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await;
                            if snap.service_connected {
                                break;
                            }
                        }
                    }
                    IntegrationActionOutcome::Completed(snap)
                }
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for attempt in 0..24 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let require_pipe = attempt < 16;
                        let done = matches_target(&snap, require_pipe);
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if matches_target(&snap, false) {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            if app.services_list.is_some() {
                                app.refresh_services_list(cx);
                            }
                            let msg = match op {
                                HelperServiceOp::InstallAndStart => s.notif_helper_svc_installed,
                                HelperServiceOp::Start => s.notif_helper_svc_started,
                                HelperServiceOp::Stop => s.notif_helper_svc_stopped,
                                HelperServiceOp::Uninstall => s.notif_helper_svc_uninstalled,
                            };
                            app.notify_info(msg, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            if app.services_list.is_some() {
                                app.refresh_services_list(cx);
                            }
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::MissingServiceBinary => {
                            app.refresh_system_integration_status(cx);
                            app.notify_error(s.notif_helper_svc_no_binary, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_helper_svc_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_affinity_dialog(
        &mut self,
        pid: u32,
        process_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let window_handle = window.window_handle();
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { get_affinity(pid) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| match res {
                Ok(aff) => {
                    if window.has_active_dialog(cx) {
                        return;
                    }
                    let editor = cx.new(|_| AffinityEditorState {
                        pid,
                        process_name,
                        system_mask: aff.system_mask,
                        selected_mask: aff.process_mask,
                    });
                    views::processes::show_affinity_dialog(
                        app_entity.clone(),
                        editor,
                        palette,
                        lang,
                        window,
                        cx,
                    );
                    app_entity.update(cx, |_, cx| cx.notify());
                    window.refresh();
                }
                Err(e) => {
                    app_entity.update(cx, |this, cx| {
                        let err_prefix = tr(this.prefs.language).notif_affinity_err;
                        this.notify_error(
                            format!("{err_prefix} ({process_name}): {e}"),
                            window,
                            cx,
                        );
                    });
                }
            });
        })
        .detach();
    }

    pub(crate) fn apply_affinity(
        &mut self,
        pid: u32,
        name: String,
        mask: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_affinity_updated;
        let cores_word = s.dlg_cores;
        self.run_process_action(
            format!("{} ({name})", s.dlg_affinity_title),
            move || {
                set_affinity(pid, mask)
                    .map(|()| {
                        format!(
                            "{ok_prefix}: {name} (PID {pid}) — {} {cores_word}",
                            mask.count_ones()
                        )
                    })
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    // --- Keyboard Action Handlers ---

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if self.active_tab == ActiveTab::Processes {
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else if matches!(
            self.active_tab,
            ActiveTab::AppHistory
                | ActiveTab::Startup
                | ActiveTab::Users
                | ActiveTab::Details
                | ActiveTab::Services
        ) {
            self.extra_search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.active_tab = ActiveTab::Processes;
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn on_dismiss_or_clear(
        &mut self,
        _: &DismissOrClear,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            if let Some(st) = self.active_file_lock_state.take() {
                st.update(cx, |state, _| {
                    state.closed = true;
                });
            }
            window.close_dialog(cx);
            return;
        }
        if !self.search_query.is_empty() {
            self.search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search_query = SharedString::default();
            self.port_search_cache = None;
            self.projected_dirty = true;
            cx.notify();
            return;
        }
        if !self.extra_search_query.is_empty() {
            self.extra_search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.extra_search_query = SharedString::default();
            cx.notify();
            return;
        }
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn refresh_current_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poller.refresh_now();
        if self.active_tab == ActiveTab::Startup {
            self.refresh_startup_entries(cx);
        } else if self.active_tab == ActiveTab::Services {
            self.refresh_services_list(cx);
        } else if self.active_tab == ActiveTab::Settings {
            self.refresh_system_integration_status(cx);
        } else if self.active_tab == ActiveTab::Processes
            && self.prefs.show_process_inspector
            && self.selected_process.is_some()
        {
            self.refresh_active_inspector_tab(cx);
        }
        self.notify_info(tr(self.prefs.language).notif_refreshed, window, cx);
    }

    fn on_refresh_now(&mut self, _: &RefreshNow, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_current_view(window, cx);
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_pause(cx);
    }

    fn on_kill_selected(
        &mut self,
        _: &KillSelectedProcess,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.active_tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        ) || window.has_active_dialog(cx)
            || window.has_focused_input(cx)
        {
            return;
        }
        if let Some(proc) = self.selected_process_info().cloned() {
            self.action_kill(proc.pid, proc.name, window, cx);
        }
    }

    fn on_tab_processes(&mut self, _: &TabProcesses, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Processes, cx);
    }

    fn on_tab_performance(&mut self, _: &TabPerformance, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Performance, cx);
    }

    fn on_tab_app_history(&mut self, _: &TabAppHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::AppHistory, cx);
    }

    fn on_tab_startup(&mut self, _: &TabStartup, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Startup, cx);
    }

    fn on_tab_users(&mut self, _: &TabUsers, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Users, cx);
    }

    fn on_tab_details(&mut self, _: &TabDetails, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Details, cx);
    }

    fn on_tab_services(&mut self, _: &TabServices, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Services, cx);
    }

    fn on_tab_settings(&mut self, _: &TabSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_tab(ActiveTab::Settings, cx);
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar_collapsed(cx);
    }

    fn on_cycle_theme(&mut self, _: &CycleThemeStyle, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.prefs.theme.style {
            ThemeStyle::Antigravity => ThemeStyle::TaskManager,
            ThemeStyle::TaskManager => ThemeStyle::Antigravity,
        };
        self.set_theme_style(next, window, cx);
    }

    fn on_toggle_mode(&mut self, _: &ToggleColorMode, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_color_mode(window, cx);
    }

    fn on_run_new_task(
        &mut self,
        _: &RunNewTaskAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_run_task_dialog(window, cx);
    }

    fn on_open_file_lock_finder(
        &mut self,
        _: &OpenFileLockFinder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_lock_dialog(window, cx);
    }

    fn on_toggle_always_on_top(
        &mut self,
        _: &ToggleAlwaysOnTop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_always_on_top(window, cx);
    }

    fn on_open_native_taskmgr(
        &mut self,
        _: &OpenNativeTaskMgr,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_launch_native_taskmgr(window, cx);
    }

    fn on_restart_as_admin(
        &mut self,
        _: &RestartAsAdmin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_restart_as_admin(window, cx);
    }

    pub(crate) fn inspect_selected_process(&mut self, cx: &mut Context<Self>) {
        if self.selected_process.is_none() {
            return;
        }
        if !self.prefs.show_process_inspector {
            self.prefs.show_process_inspector = true;
            self.prefs.save();
        }
        self.inspector_anim.animate_to(1.0, MOTION_DURATION_MS);
        self.sync_inspector_for_selection(cx);
        cx.notify();
    }

    pub(crate) fn action_restart_process(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_restarted;
        let label = format!("{} ({name})", s.ctx_restart_process);
        self.run_process_action(
            label,
            move || {
                restart_process(pid, None)
                    .map(|new_pid| match new_pid {
                        Some(np) => format!("{ok_prefix}: {name} (PID {pid} → {np})"),
                        None => format!("{ok_prefix}: {name}"),
                    })
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_open_properties(
        &mut self,
        exe_path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = exe_path else {
            self.notify_error(
                format!("{}: {name}", tr(self.prefs.language).notif_path_unavailable),
                window,
                cx,
            );
            return;
        };
        if let Err(err) = open_file_properties(&path) {
            self.notify_error(format!("{name}: {err}"), window, cx);
        }
    }

    pub(crate) fn action_copy_command_line(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.target_key.is_some_and(|k| k.pid == pid)
            && let LoadState::Loaded(peb) = &self.inspector.peb
        {
            match peb
                .command_line
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
            {
                None => {
                    self.notify_error(
                        format!(
                            "{name}: {}",
                            tr(self.prefs.language).notif_cmdline_unavailable
                        ),
                        window,
                        cx,
                    );
                }
                Some(cmd) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_string()));
                    self.notify_subtle_info(
                        format!("{}: {name}", tr(self.prefs.language).notif_copied_cmdline),
                        window,
                        cx,
                    );
                }
            }
            return;
        }

        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { inspect_peb(pid) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(peb) => match peb
                        .command_line
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    {
                        Some(cmd) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_string()));
                            app.notify_subtle_info(
                                format!("{}: {name}", tr(app.prefs.language).notif_copied_cmdline),
                                window,
                                cx,
                            );
                        }
                        None => {
                            app.notify_error(
                                format!(
                                    "{name}: {}",
                                    tr(app.prefs.language).notif_cmdline_unavailable
                                ),
                                window,
                                cx,
                            );
                        }
                    },
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_search_online(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = google_process_search_url(&name);
        if let Err(err) = open_url_in_browser(&url) {
            self.notify_error(format!("{name}: {err}"), window, cx);
        }
    }

    pub(crate) fn action_virustotal_sha256(
        &mut self,
        exe_path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = exe_path else {
            self.notify_error(
                format!("{}: {name}", tr(self.prefs.language).notif_path_unavailable),
                window,
                cx,
            );
            return;
        };
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let hash = compute_file_sha256(&path)?;
                    let url = virustotal_file_url(&hash);
                    open_url_in_browser(&url)?;
                    Ok::<String, sys_core::SysError>(hash)
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(_) => {
                        app.notify_subtle_info(
                            format!("{}: {name}", tr(app.prefs.language).notif_vt_opened),
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_export_table(
        &mut self,
        scope: ExportScope,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let default_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|home| {
                let desktop = home.join("Desktop");
                if desktop.is_dir() { desktop } else { home }
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = suggested_export_filename(scope.slug(), format);

        enum ExportPayload {
            Processes(Vec<ProcessInfo>, FxHashMap<u32, f32>),
            Services(Vec<ServiceInfo>),
        }

        let (row_count, payload) = match scope {
            ExportScope::Processes => {
                self.ensure_projected();
                let mut indices = Vec::new();
                for row in &self.projected.rows {
                    if let ProcessDisplayRow::Process { index, .. } = row {
                        indices.push(*index);
                    }
                }
                let list: Vec<ProcessInfo> = indices
                    .into_iter()
                    .filter_map(|idx| self.snapshot.processes.get(idx).cloned())
                    .collect();
                (
                    list.len(),
                    ExportPayload::Processes(
                        list,
                        self.snapshot.gpu.per_process_gpu_percent.clone(),
                    ),
                )
            }
            ExportScope::Details => {
                let indices = views::extra_tabs::sorted_filtered_details_indices(
                    &self.snapshot.processes,
                    self.extra_search_query.as_ref(),
                    self.details_sort,
                );
                let list: Vec<ProcessInfo> = indices
                    .into_iter()
                    .filter_map(|idx| self.snapshot.processes.get(idx).cloned())
                    .collect();
                (
                    list.len(),
                    ExportPayload::Processes(
                        list,
                        self.snapshot.gpu.per_process_gpu_percent.clone(),
                    ),
                )
            }
            ExportScope::Services => {
                let list = views::extra_tabs::sorted_filtered_services(
                    self.services_list.as_deref(),
                    self.services_filter,
                    self.extra_search_query.as_ref(),
                );
                (list.len(), ExportPayload::Services(list))
            }
        };

        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        let window_handle = window.window_handle();
        let ok_prefix = s.notif_exported_prefix;
        let rows_word = s.notif_exported_rows_word;
        let fail_prefix = s.notif_export_failed;

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest_path))) = rx.await else {
                return;
            };
            let write_res = cx
                .background_executor()
                .spawn(async move {
                    let content = match (payload, format) {
                        (ExportPayload::Processes(list, gpu), ExportFormat::Csv) => {
                            export_processes_csv(&list, &gpu)
                        }
                        (ExportPayload::Processes(list, gpu), ExportFormat::Json) => {
                            export_processes_json(&list, &gpu)
                                .map_err(|e| std::io::Error::other(e.to_string()))?
                        }
                        (ExportPayload::Services(list), ExportFormat::Csv) => {
                            export_services_csv(&list)
                        }
                        (ExportPayload::Services(list), ExportFormat::Json) => {
                            export_services_json(&list)
                                .map_err(|e| std::io::Error::other(e.to_string()))?
                        }
                    };
                    std::fs::write(&dest_path, content.as_bytes())?;
                    Ok::<PathBuf, std::io::Error>(dest_path)
                })
                .await;

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match write_res {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        app.notify_info(
                            format!("{ok_prefix} {row_count} {rows_word} → {name}"),
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        app.notify_error(format!("{fail_prefix}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_shortcuts_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        views::settings::show_shortcuts_dialog(
            self.palette.clone(),
            self.prefs.language,
            window,
            cx,
        );
        window.refresh();
    }

    fn page_step_rows(window: &Window) -> usize {
        ((f32::from(window.viewport_size().height) - 210.0) / 34.0)
            .floor()
            .max(5.0) as usize
    }

    fn step_active_list_selection(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        let strategy = if delta <= 0 {
            ScrollStrategy::Top
        } else {
            ScrollStrategy::Bottom
        };
        match self.active_tab {
            ActiveTab::Processes if !self.prefs.less_details => {
                self.ensure_projected();
                let current_idx = self.selected_group_key.as_deref().and_then(|gk| {
                    self.projected.rows.iter().position(|r| {
                        matches!(r, ProcessDisplayRow::GroupHeader { group_key, .. } if group_key == gk)
                    })
                }).or_else(|| {
                    self.selected_process.and_then(|pk| {
                        self.projected.rows.iter().position(|r| match r {
                            ProcessDisplayRow::Process { index, .. } => self
                                .snapshot
                                .processes
                                .get(*index)
                                .is_some_and(|p| p.key() == pk),
                            _ => false,
                        })
                    })
                });
                let next =
                    step_selectable_index(self.projected.rows.len(), current_idx, delta, |i| {
                        matches!(
                            self.projected.rows.get(i),
                            Some(
                                ProcessDisplayRow::GroupHeader { .. }
                                    | ProcessDisplayRow::Process { .. }
                            )
                        )
                    });
                if let Some(idx) = next {
                    match &self.projected.rows[idx] {
                        ProcessDisplayRow::GroupHeader {
                            representative_index,
                            group_key,
                            ..
                        } => {
                            if let Some(p) = self.snapshot.processes.get(*representative_index) {
                                let pk = p.key();
                                let pid = p.pid;
                                let gk = group_key.clone();
                                self.select_process_row(
                                    Some(pk),
                                    Some(pid),
                                    Some(gk),
                                    Some(idx),
                                    cx,
                                );
                            }
                        }
                        ProcessDisplayRow::Process { index, .. } => {
                            if let Some(p) = self.snapshot.processes.get(*index) {
                                let pk = p.key();
                                let pid = p.pid;
                                self.select_process_row(Some(pk), Some(pid), None, Some(idx), cx);
                            }
                        }
                        _ => {}
                    }
                    self.scroll_handle.scroll_to_item(idx, strategy);
                }
            }
            ActiveTab::Details => {
                let indices = views::extra_tabs::sorted_filtered_details_indices(
                    &self.snapshot.processes,
                    self.extra_search_query.as_ref(),
                    self.details_sort,
                );
                let current_idx = self.selected_process.and_then(|pk| {
                    indices.iter().position(|&proc_i| {
                        self.snapshot
                            .processes
                            .get(proc_i)
                            .is_some_and(|p| p.key() == pk)
                    })
                });
                if let Some(next_pos) =
                    step_selectable_index(indices.len(), current_idx, delta, |_| true)
                    && let Some(proc) = self.snapshot.processes.get(indices[next_pos])
                {
                    let pk = proc.key();
                    let pid = proc.pid;
                    self.select_process_row(Some(pk), Some(pid), None, None, cx);
                    self.details_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                }
            }
            ActiveTab::Services => {
                let services = views::extra_tabs::sorted_filtered_services(
                    self.services_list.as_deref(),
                    self.services_filter,
                    self.extra_search_query.as_ref(),
                );
                let current_idx = self
                    .selected_service_name
                    .as_deref()
                    .and_then(|nm| services.iter().position(|sv| sv.name == nm));
                if let Some(next_pos) =
                    step_selectable_index(services.len(), current_idx, delta, |_| true)
                {
                    self.selected_service_name = Some(services[next_pos].name.clone());
                    self.services_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                    cx.notify();
                }
            }
            ActiveTab::Startup => {
                let entries = views::extra_tabs::filtered_startup_entries(
                    self.startup_entries.as_deref(),
                    self.extra_search_query.as_ref(),
                );
                let current_idx = self.selected_startup_key.as_ref().and_then(|(src, nm)| {
                    entries
                        .iter()
                        .position(|e| e.source == *src && e.name == *nm)
                });
                if let Some(next_pos) =
                    step_selectable_index(entries.len(), current_idx, delta, |_| true)
                {
                    let entry = &entries[next_pos];
                    self.selected_startup_key = Some((entry.source, entry.name.clone()));
                    self.startup_scroll_handle
                        .scroll_to_item(next_pos, strategy);
                    cx.notify();
                }
            }
            ActiveTab::Users => {
                let s = tr(self.prefs.language);
                let (_, rows) = views::extra_tabs::visible_user_rows(
                    &self.snapshot.processes,
                    &self.snapshot.gpu.per_process_gpu_percent,
                    self.extra_search_query.as_ref(),
                    &self.expanded_users,
                    s.users_unknown,
                );
                let current_idx = self.selected_process.and_then(|pk| {
                    rows.iter().position(|r| match r {
                        views::extra_tabs::UserDisplayRow::Process(proc_i) => self
                            .snapshot
                            .processes
                            .get(*proc_i)
                            .is_some_and(|p| p.key() == pk),
                        _ => false,
                    })
                });
                if let Some(next_pos) = step_selectable_index(rows.len(), current_idx, delta, |i| {
                    matches!(
                        rows.get(i),
                        Some(views::extra_tabs::UserDisplayRow::Process(_))
                    )
                }) && let views::extra_tabs::UserDisplayRow::Process(proc_i) = rows[next_pos]
                    && let Some(proc) = self.snapshot.processes.get(proc_i)
                {
                    let pk = proc.key();
                    let pid = proc.pid;
                    self.select_process_row(Some(pk), Some(pid), None, None, cx);
                    self.users_scroll_handle.scroll_to_item(next_pos, strategy);
                }
            }
            _ => {}
        }
    }

    fn on_nav_up(&mut self, _: &NavUp, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(-1, window, cx);
    }

    fn on_nav_down(&mut self, _: &NavDown, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(1, window, cx);
    }

    fn on_nav_page_up(&mut self, _: &NavPageUp, window: &mut Window, cx: &mut Context<Self>) {
        let step = Self::page_step_rows(window) as isize;
        self.step_active_list_selection(-step, window, cx);
    }

    fn on_nav_page_down(&mut self, _: &NavPageDown, window: &mut Window, cx: &mut Context<Self>) {
        let step = Self::page_step_rows(window) as isize;
        self.step_active_list_selection(step, window, cx);
    }

    fn on_nav_home(&mut self, _: &NavHome, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(isize::MIN, window, cx);
    }

    fn on_nav_end(&mut self, _: &NavEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.step_active_list_selection(isize::MAX, window, cx);
    }

    fn set_selected_node_expanded(&mut self, want_expanded: bool, cx: &mut Context<Self>) {
        if self.active_tab != ActiveTab::Processes || self.prefs.less_details {
            return;
        }
        if let Some(gk) = self.selected_group_key.clone() {
            let currently_expanded = self.expanded_groups.contains(&gk);
            if currently_expanded != want_expanded {
                self.toggle_group_expanded(gk, cx);
            }
            return;
        }
        if self.view_mode == ProcessViewMode::Tree
            && let Some(pk) = self.selected_process
        {
            self.ensure_projected();
            let has_children = self.projected.rows.iter().any(|r| {
                matches!(r, ProcessDisplayRow::Process { index, has_children: true, .. }
                    if self.snapshot.processes.get(*index).is_some_and(|p| p.key() == pk))
            });
            if has_children {
                let is_collapsed = self.collapsed_tree_nodes.contains(&pk);
                if is_collapsed == want_expanded {
                    self.toggle_tree_node(pk, cx);
                }
            }
        }
    }

    fn on_nav_collapse(&mut self, _: &NavCollapse, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.set_selected_node_expanded(false, cx);
    }

    fn on_nav_expand(&mut self, _: &NavExpand, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.set_selected_node_expanded(true, cx);
    }

    fn on_nav_activate(&mut self, _: &NavActivate, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        if self.active_tab == ActiveTab::Processes && !self.prefs.less_details {
            if let Some(gk) = self.selected_group_key.clone() {
                self.toggle_group_expanded(gk, cx);
            } else {
                self.inspect_selected_process(cx);
            }
        } else if matches!(self.active_tab, ActiveTab::Details | ActiveTab::Users)
            && self.selected_process.is_some()
        {
            self.active_tab = ActiveTab::Processes;
            self.inspect_selected_process(cx);
        }
    }

    fn on_copy_selection(
        &mut self,
        _: &CopySelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        let s = tr(self.prefs.language);
        let summary = match self.active_tab {
            ActiveTab::Services => {
                let Some(name) = self.selected_service_name.as_deref() else {
                    return;
                };
                let Some(sv) = self
                    .services_list
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|sv| sv.name == name)
                else {
                    return;
                };
                let pid_str = sv
                    .pid
                    .map(|pid| format!("PID {pid}"))
                    .unwrap_or_else(|| "—".to_string());
                format!(
                    "{} | {} | {:?} | {pid_str}",
                    sv.name, sv.display_name, sv.state
                )
            }
            ActiveTab::Startup => {
                let Some((src, name)) = self.selected_startup_key.as_ref() else {
                    return;
                };
                let Some(entry) = self
                    .startup_entries
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|e| e.source == *src && e.name == *name)
                else {
                    return;
                };
                format!("{} | {} | {}", entry.name, entry.publisher, entry.command)
            }
            _ => {
                let Some(proc) = self.selected_process_info() else {
                    return;
                };
                let path = proc
                    .metadata
                    .as_deref()
                    .and_then(|m| m.exe_path.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| proc.name.clone());
                format!(
                    "{} (PID {}) | {} | CPU {:.1}% | MEM {} | {path}",
                    proc.display_name(),
                    proc.pid,
                    status_label_i18n(proc.status, self.prefs.language),
                    proc.cpu_percent,
                    format_bytes(proc.memory_private_bytes),
                )
            }
        };
        cx.write_to_clipboard(ClipboardItem::new_string(summary));
        self.notify_subtle_info(s.notif_copied_process_row, window, cx);
    }

    fn on_kill_tree_selected(
        &mut self,
        _: &KillProcessTreeSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.active_tab,
            ActiveTab::Processes | ActiveTab::Details | ActiveTab::Users
        ) || window.has_active_dialog(cx)
            || window.has_focused_input(cx)
        {
            return;
        }
        if let Some(proc) = self.selected_process_info().cloned() {
            self.action_kill_tree(proc.pid, proc.name, window, cx);
        }
    }

    fn on_export_current_table(
        &mut self,
        _: &ExportCurrentTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let scope = match self.active_tab {
            ActiveTab::Details => ExportScope::Details,
            ActiveTab::Services => ExportScope::Services,
            _ => ExportScope::Processes,
        };
        self.action_export_table(scope, ExportFormat::Csv, window, cx);
    }

    fn on_show_shortcuts_help(
        &mut self,
        _: &ShowShortcutsHelp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || window.has_focused_input(cx) {
            return;
        }
        self.open_shortcuts_dialog(window, cx);
    }

    /// Renders a clean, well-proportioned 34px operational footer with Less/More details toggle,
    /// live telemetry pills, clickable speed selector, and labeled Pause/Refresh controls.
    fn render_footer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let s = tr(self.prefs.language);
        let snap = &self.snapshot;
        let tnum = tabular_font_features();
        let less = self.prefs.less_details;
        let show_uptime = footer_shows_uptime(f32::from(window.viewport_size().width));
        let speed_label = UPDATE_SPEEDS_MS
            .iter()
            .find(|&&(ms, _)| ms == self.prefs.poll_interval_ms)
            .map(|&(_, label)| label)
            .unwrap_or("1.0s");
        let proc_count = snap.processes.iter().filter(|pr| pr.pid != 0).count();

        h_flex()
            .w_full()
            .h(px(34.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .justify_between()
            .px_3()
            .gap_3()
            .bg(p.titlebar_bg)
            .border_t_1()
            .border_color(p.border_subtle)
            .text_size(px(11.5))
            .text_color(p.text_muted)
            // Left: Less/More details + live counts & load readouts
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        Button::new("footer-less-more-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(if less {
                                AppIcon::Maximize2
                            } else {
                                AppIcon::Minimize2
                            }))
                            .label(if less { s.more_details } else { s.less_details })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_less_details(!less, cx);
                            })),
                    )
                    .when(!less, |el| {
                        el.child(div().w(px(1.0)).h(px(14.0)).bg(p.divider))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_3()
                                    .font_features(tnum.clone())
                                    .child(format!(
                                        "{} {}",
                                        format_count(proc_count as u64),
                                        s.processes_word
                                    ))
                                    .child(format!(
                                        "{} {}",
                                        format_count(u64::from(snap.cpu.thread_count)),
                                        s.threads_word
                                    ))
                                    .child(format!(
                                        "{} {}",
                                        format_count(u64::from(snap.cpu.handle_count)),
                                        s.handles_word
                                    )),
                            )
                            .child(div().w(px(1.0)).h(px(14.0)).bg(p.divider))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2p5()
                                    .font_features(tnum.clone())
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div().size(px(6.0)).rounded_full().bg(p.chart_cpu),
                                            )
                                            .child(format!(
                                                "{} {}",
                                                s.cpu_short,
                                                format_percent_int(snap.cpu.total_percent)
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(p.chart_memory),
                                            )
                                            .child(format!(
                                                "{} {}",
                                                s.ram_short,
                                                format_percent_int(snap.memory.usage_percent)
                                            )),
                                    )
                                    .when(show_uptime, |el| {
                                        el.child(div().whitespace_nowrap().child(format!(
                                            "{} {}",
                                            s.uptime_word,
                                            format_uptime(snap.cpu.uptime_seconds)
                                        )))
                                    }),
                            )
                    }),
            )
            // Right: intuitive pill controls for Speed, Pause/Resume, and Refresh
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .child(
                        Button::new("footer-speed-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(AppIcon::Clock))
                            .label(speed_label)
                            .tooltip(s.update_speed_tip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_poll_interval(window, cx);
                            })),
                    )
                    .child({
                        let effective_paused = self.effective_paused();
                        let pause_label = if self.is_paused {
                            s.resume
                        } else if self.ctrl_freeze_active {
                            s.footer_paused_ctrl
                        } else {
                            s.pause
                        };
                        Button::new("footer-pause")
                            .xsmall()
                            .map(|b| {
                                if effective_paused {
                                    b.warning()
                                } else {
                                    b.ghost()
                                }
                            })
                            .icon(Icon::new(if effective_paused && self.is_paused {
                                AppIcon::Play
                            } else {
                                AppIcon::Pause
                            }))
                            .label(pause_label)
                            .tooltip(if self.is_paused {
                                s.resume_tip
                            } else {
                                s.pause_tip
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_pause(cx);
                            }))
                    })
                    .child(
                        Button::new("footer-refresh")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(AppIcon::RefreshCw))
                            .label(s.refresh)
                            .tooltip(s.refresh_tip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh_current_view(window, cx);
                            })),
                    ),
            )
    }
}

impl Focusable for RustMgrApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RustMgrApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Step 0: Clear stale cross-tab filter text when switching between extra sidebar tabs.
        if self.extra_search_clear_pending {
            self.extra_search_clear_pending = false;
            self.extra_search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }

        // Step 1: Advance smooth mouse-wheel scrolling across all scrollable views (yielding
        // immediately if the user dragged a scrollbar thumb away from our last written offset).
        for target in ScrollTarget::ALL {
            let base = self.scroll_base_handle(target);
            let cur = base.offset();
            let cur_y = f32::from(cur.y);
            let state = &mut self.smooth_scrolls[target as usize];
            if state.active {
                if (cur_y - state.last_written_y).abs() > 2.0 {
                    // External scroll (e.g., scrollbar drag or programmatic jump) took over.
                    state.active = false;
                    state.last_y = cur_y;
                } else {
                    let max_y = f32::from(base.max_offset().height).max(0.0);
                    let raw_y = state.anim.value();
                    let done = !state.anim.is_active() || (raw_y - state.anim.to).abs() < 0.25;
                    let y = if done {
                        state.anim.to.clamp(-max_y, 0.0)
                    } else {
                        raw_y.clamp(-max_y, 0.0)
                    };
                    base.set_offset(point(cur.x, px(y)));
                    state.last_written_y = y;
                    state.last_y = y;
                    if done {
                        state.active = false;
                    }
                }
            } else {
                state.last_y = cur_y;
            }
        }

        // Step 2: Advance phase-locked continuous oscilloscope head and sync cached chart series
        // once per telemetry sequence when viewing Performance (or at <= 1 FPS when unfocused / Eco).
        let window_active = window.is_window_active();
        self.last_window_active = window_active;
        if !window_active && self.ctrl_freeze_active {
            self.ctrl_freeze_active = false;
            if let Some(pending) = self.pending_snapshot_during_ctrl.take() {
                self.snapshot = pending;
                self.projected_dirty = true;
            }
        }
        if self.active_tab == ActiveTab::Performance && !self.prefs.less_details {
            self.advance_chart_scroll(window_active);
            if self.prefs.eco_charts_1fps {
                if self.perf_chart_cache.sequence == 0
                    || self.last_eco_chart_sync.elapsed() >= Duration::from_millis(950)
                {
                    self.perf_chart_cache.sync_from(&self.snapshot);
                    self.last_eco_chart_sync = Instant::now();
                }
            } else {
                self.perf_chart_cache.sync_from(&self.snapshot);
            }
        }

        // Step 3: Recompute process projection (including active group expand/collapse animations).
        self.ensure_projected();

        // Step 4: Clear closing inspector snapshot and release heavy per-tab payloads once close
        // animation settles so closed inspector tabs never linger in RAM.
        if self.inspector_anim.to < 0.01 && !self.inspector_anim.is_active() {
            self.closing_inspector_snapshot = None;
            if !self.prefs.show_process_inspector || self.selected_process.is_none() {
                self.inspector.release_heavy_payloads();
            }
        }

        // Step 5: Drive short interactive UI transitions and smooth mouse-wheel scrolling at native
        // VSync cadence while active (0% idle GPU once complete), while pacing continuous
        // Performance oscilloscope scrolling at 20/10/1 FPS.
        let any_smooth_scroll = self.smooth_scrolls.iter().any(|s| s.active);
        let need_anim_frame = self.sidebar_width_anim.is_active()
            || self.inspector_anim.is_active()
            || !self.group_anims.is_empty()
            || any_smooth_scroll;
        if need_anim_frame {
            window.request_animation_frame();
        }

        let need_perf_scroll = perf_chart_should_animate(
            window_active,
            self.active_tab,
            self.prefs.less_details,
            self.is_paused,
            self.snapshot.sequence,
        );
        if need_perf_scroll && !self.perf_chart_frame_scheduled {
            self.perf_chart_frame_scheduled = true;
            let interval = perf_chart_frame_interval(
                &self.perf_resource,
                self.cpu_chart_view,
                self.prefs.eco_charts_1fps,
            );
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(interval).await;
                let _ = this.update(cx, |app, cx| {
                    app.perf_chart_frame_scheduled = false;
                    if perf_chart_should_animate(
                        app.last_window_active,
                        app.active_tab,
                        app.prefs.less_details,
                        app.is_paused,
                        app.snapshot.sequence,
                    ) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let need_flash_frame = window_active
            && self.active_tab == ActiveTab::Processes
            && !self.prefs.less_details
            && self.has_active_flashes();
        if need_flash_frame && !self.flash_anim_frame_scheduled {
            self.flash_anim_frame_scheduled = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FLASH_ANIM_INTERVAL).await;
                let _ = this.update(cx, |app, cx| {
                    app.flash_anim_frame_scheduled = false;
                    if app.last_window_active
                        && app.active_tab == ActiveTab::Processes
                        && !app.prefs.less_details
                        && app.has_active_flashes()
                    {
                        app.projected_dirty = true;
                        cx.notify();
                    } else if !app.exiting_flashes.is_empty() {
                        app.exiting_flashes.clear();
                        app.projected_dirty = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let p = self.palette.clone();
        let tab = self.active_tab;
        let less_details = self.prefs.less_details;

        let main_content = if less_details {
            views::processes::render_processes_view(self, window, cx).into_any_element()
        } else {
            match tab {
                ActiveTab::Processes => {
                    views::processes::render_processes_view(self, window, cx).into_any_element()
                }
                ActiveTab::Performance => {
                    views::performance::render_performance_view(self, window, cx).into_any_element()
                }
                ActiveTab::AppHistory => {
                    views::extra_tabs::render_app_history_view(self, cx).into_any_element()
                }
                ActiveTab::Startup => {
                    views::extra_tabs::render_startup_view(self, cx).into_any_element()
                }
                ActiveTab::Users => {
                    views::extra_tabs::render_users_view(self, cx).into_any_element()
                }
                ActiveTab::Details => {
                    views::extra_tabs::render_details_view(self, cx).into_any_element()
                }
                ActiveTab::Services => {
                    views::extra_tabs::render_services_view(self, cx).into_any_element()
                }
                ActiveTab::Settings => {
                    views::settings::render_settings_view(self, window, cx).into_any_element()
                }
            }
        };

        // IMPORTANT:
        // 1. `.overflow_hidden()` on `rustmgr-shell` prevents any stray clipped glyph from ever
        //    protruding below the bottom window edge.
        // 2. The outer container MUST NOT carry `.track_focus(...)` so `TitleBar`'s native Windows
        //    `WindowControlArea::{Min, Max, Close, Drag}` hitboxes always work reliably.
        v_flex()
            .id("rustmgr-shell")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas_bg)
            .text_color(p.text_primary)
            .font_family(p.font_ui)
            .child(views::titlebar::render_titlebar(self, window, cx))
            .child(
                v_flex()
                    .id("rustmgr-workspace")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .key_context("RustMgr")
                    .track_focus(&self.focus_handle)
                    .on_modifiers_changed(cx.listener(
                        |this, ev: &ModifiersChangedEvent, window, cx| {
                            let freeze = should_ctrl_freeze(
                                ev.modifiers.control,
                                ev.modifiers.alt,
                                window.is_window_active(),
                                window.has_focused_input(cx),
                                window.has_active_dialog(cx),
                                this.active_tab,
                            );
                            if freeze != this.ctrl_freeze_active {
                                if freeze {
                                    this.ctrl_freeze_active = true;
                                    cx.notify();
                                } else {
                                    this.clear_ctrl_freeze(cx);
                                }
                            }
                        },
                    ))
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if let Some((col, start_x, start_w)) = this.resizing_column {
                            let new_w = start_w + (f32::from(ev.position.x) - start_x);
                            match col {
                                ResizableColumn::Name => this.prefs.column_widths.name = new_w,
                                ResizableColumn::Pid => this.prefs.column_widths.pid = new_w,
                                ResizableColumn::Status => this.prefs.column_widths.status = new_w,
                                ResizableColumn::Cpu => this.prefs.column_widths.cpu = new_w,
                                ResizableColumn::Memory => this.prefs.column_widths.memory = new_w,
                                ResizableColumn::Disk => this.prefs.column_widths.disk = new_w,
                                ResizableColumn::Gpu => this.prefs.column_widths.gpu = new_w,
                                ResizableColumn::Threads => {
                                    this.prefs.column_widths.threads = new_w
                                }
                            }
                            this.prefs.column_widths.clamp_all();
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.resizing_column.take().is_some() {
                                this.prefs.save();
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.resizing_column.take().is_some() {
                                this.prefs.save();
                                cx.notify();
                            }
                        }),
                    )
                    .on_action(cx.listener(Self::on_focus_search))
                    .on_action(cx.listener(Self::on_dismiss_or_clear))
                    .on_action(cx.listener(Self::on_refresh_now))
                    .on_action(cx.listener(Self::on_toggle_pause))
                    .on_action(cx.listener(Self::on_kill_selected))
                    .on_action(cx.listener(Self::on_kill_tree_selected))
                    .on_action(cx.listener(Self::on_copy_selection))
                    .on_action(cx.listener(Self::on_export_current_table))
                    .on_action(cx.listener(Self::on_show_shortcuts_help))
                    .on_action(cx.listener(Self::on_nav_up))
                    .on_action(cx.listener(Self::on_nav_down))
                    .on_action(cx.listener(Self::on_nav_page_up))
                    .on_action(cx.listener(Self::on_nav_page_down))
                    .on_action(cx.listener(Self::on_nav_home))
                    .on_action(cx.listener(Self::on_nav_end))
                    .on_action(cx.listener(Self::on_nav_collapse))
                    .on_action(cx.listener(Self::on_nav_expand))
                    .on_action(cx.listener(Self::on_nav_activate))
                    .on_action(cx.listener(Self::on_tab_processes))
                    .on_action(cx.listener(Self::on_tab_performance))
                    .on_action(cx.listener(Self::on_tab_app_history))
                    .on_action(cx.listener(Self::on_tab_startup))
                    .on_action(cx.listener(Self::on_tab_users))
                    .on_action(cx.listener(Self::on_tab_details))
                    .on_action(cx.listener(Self::on_tab_services))
                    .on_action(cx.listener(Self::on_tab_settings))
                    .on_action(cx.listener(Self::on_toggle_sidebar))
                    .on_action(cx.listener(Self::on_cycle_theme))
                    .on_action(cx.listener(Self::on_toggle_mode))
                    .on_action(cx.listener(Self::on_run_new_task))
                    .on_action(cx.listener(Self::on_open_file_lock_finder))
                    .on_action(cx.listener(Self::on_toggle_always_on_top))
                    .on_action(cx.listener(Self::on_open_native_taskmgr))
                    .on_action(cx.listener(Self::on_restart_as_admin))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .when(!less_details, |el| {
                                el.child(views::sidebar::render_sidebar(self, cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(main_content)
                                    .with_animation(
                                        ("tab-transition", tab as usize),
                                        Animation::new(Duration::from_millis(180))
                                            .with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                                        |el, delta| {
                                            el.opacity(0.65 + 0.35 * delta)
                                                .mt(px((1.0 - delta) * 6.0))
                                        },
                                    ),
                            ),
                    )
                    .when(!less_details, |el| el.child(self.render_footer(window, cx))),
            )
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}

/// Snapshot of IFEO replacement and optional `rustmgr-svc` helper service status gathered off-UI.
pub(crate) struct SystemIntegrationSnapshot {
    ifeo: IfeoStatus,
    service_info: HelperServiceInfo,
    service_connected: bool,
}

enum IntegrationActionOutcome {
    Completed(SystemIntegrationSnapshot),
    ElevatedTrampolineLaunched,
    TrampolinePending(SystemIntegrationSnapshot),
    Cancelled,
    MissingServiceBinary,
    Failed {
        message: String,
        snapshot: SystemIntegrationSnapshot,
    },
}

/// Pre-warms Windows COM drag-drop registration (`CLSID_DragDropHelper`) and the shared
/// DirectWrite system font collection in parallel while the main thread initializes D3D11/DXGI.
fn prewarm_ui_subsystems() {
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

/// Queries IFEO status, SCM service installation state, sibling binary presence, and Named Pipe
/// reachability. Blocking Win32 helper — MUST only be invoked on `cx.background_executor()`.
pub(crate) fn query_system_integration_snapshot() -> SystemIntegrationSnapshot {
    let current_exe = std::env::current_exe().ok();
    let ifeo = current_exe
        .as_deref()
        .map(query_ifeo_status)
        .unwrap_or_else(|| IfeoStatus::Error("unable to resolve current executable".to_string()));
    let service_info = current_exe
        .as_deref()
        .map(service_ipc::query_service_info)
        .unwrap_or(HelperServiceInfo {
            state: HelperServiceState::Unknown(0),
            binary_present: false,
            binary_path: None,
        });
    let service_connected = service_ipc::is_service_reachable();
    SystemIntegrationSnapshot {
        ifeo,
        service_info,
        service_connected,
    }
}

/// Returns `true` if `err` indicates the helper-service Named Pipe is unreachable or timed out
/// (as opposed to a policy/permission rejection returned by a live service).
fn is_service_transport_error(err: &sys_core::SysError) -> bool {
    match err {
        sys_core::SysError::Io(_) | sys_core::SysError::Timeout { .. } => true,
        sys_core::SysError::NotFound { context } => {
            context.contains("pipe")
                || context.contains("CreateFileW")
                || context.contains("WaitNamedPipeW")
        }
        _ => false,
    }
}

/// Executes `direct` Win32 process control first; if it returns `AccessDenied` and the helper
/// service is connected, transparently retries via [`ServiceClient`] on the same background thread.
/// Returns `(result, service_dropped)`.
fn retry_via_service<T, FDirect, FService>(
    use_service: bool,
    direct: FDirect,
    via_service: FService,
) -> (sys_core::Result<T>, bool)
where
    FDirect: FnOnce() -> sys_core::Result<T>,
    FService: FnOnce(&ServiceClient) -> sys_core::Result<T>,
{
    match direct() {
        Ok(val) => (Ok(val), false),
        Err(err) if use_service && err.is_access_denied() => {
            let client = ServiceClient::new();
            match via_service(&client) {
                Ok(val) => (Ok(val), false),
                Err(svc_err) if is_service_transport_error(&svc_err) => (Err(err), true),
                Err(svc_err) => (Err(svc_err), false),
            }
        }
        Err(err) => (Err(err), false),
    }
}

/// Converts a `sys_core::Result<T>` into a [`LoadState<T>`], distinguishing `AccessDenied`.
fn map_sys_result<T>(res: sys_core::Result<T>) -> LoadState<T> {
    match res {
        Ok(val) => LoadState::Loaded(val),
        Err(err) => map_sys_err(err),
    }
}

fn map_sys_err<T>(err: sys_core::SysError) -> LoadState<T> {
    if err.is_access_denied() {
        LoadState::AccessDenied
    } else {
        LoadState::Error(err.to_string())
    }
}

/// Computes the `(start_y, target_y)` pair for a discrete smooth mouse-wheel tween,
/// returning `None` when the list does not overflow or the scroll is already clamped
/// at the top/bottom boundary.
fn compute_smooth_wheel_target(
    active: bool,
    anim_cur: f32,
    anim_to: f32,
    last_y: f32,
    delta_y: f32,
    max_y: f32,
) -> Option<(f32, f32)> {
    if !max_y.is_finite() || max_y <= 0.5 || !delta_y.is_finite() || delta_y.abs() < 0.5 {
        return None;
    }

    let pre_y = if active && anim_cur.is_finite() {
        anim_cur.clamp(-max_y, 0.0)
    } else if last_y.is_finite() {
        last_y.clamp(-max_y, 0.0)
    } else {
        0.0
    };
    let target_base = if active && anim_to.is_finite() {
        anim_to.clamp(-max_y, 0.0)
    } else {
        pre_y
    };
    let target_y = (target_base + delta_y).clamp(-max_y, 0.0);

    if (target_y - pre_y).abs() < 0.5 {
        return None;
    }

    Some((pre_y, target_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_wheel_scrolls_from_top_and_clamps_boundaries() {
        // Normal downward wheel tick from top (0.0)
        let (pre, target) =
            compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, -60.0, 500.0).unwrap();
        assert!((pre - 0.0).abs() < f32::EPSILON);
        assert!((target - (-60.0)).abs() < f32::EPSILON);

        // Scrolling UP at the top boundary is a no-op (no bounce)
        assert!(compute_smooth_wheel_target(false, 0.0, 0.0, 0.0, 60.0, 500.0).is_none());

        // Scrolling DOWN at the bottom boundary is a no-op (no bounce)
        assert!(compute_smooth_wheel_target(false, 0.0, 0.0, -500.0, -60.0, 500.0).is_none());

        // Scrolling UP from bottom works cleanly
        let (pre, target) =
            compute_smooth_wheel_target(false, 0.0, 0.0, -500.0, 60.0, 500.0).unwrap();
        assert!((pre - (-500.0)).abs() < f32::EPSILON);
        assert!((target - (-440.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn smooth_wheel_accumulates_mid_animation_and_clamps_shrinking_list() {
        // Rapid second wheel tick while halfway between 0 and -60
        let (pre, target) =
            compute_smooth_wheel_target(true, -25.0, -60.0, 0.0, -60.0, 500.0).unwrap();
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

        assert!(perf_chart_should_animate(
            true,
            ActiveTab::Performance,
            false,
            false,
            5
        ));
        assert!(!perf_chart_should_animate(
            false,
            ActiveTab::Performance,
            false,
            false,
            5
        ));
        assert!(!perf_chart_should_animate(
            true,
            ActiveTab::Processes,
            false,
            false,
            5
        ));
        assert!(!perf_chart_should_animate(
            true,
            ActiveTab::Performance,
            true,
            false,
            5
        ));
        assert!(!perf_chart_should_animate(
            true,
            ActiveTab::Performance,
            false,
            true,
            5
        ));
        assert!(!perf_chart_should_animate(
            true,
            ActiveTab::Performance,
            false,
            false,
            1
        ));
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
}
