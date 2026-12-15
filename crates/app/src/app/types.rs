use std::sync::{Arc, Weak};

use rustc_hash::FxHashMap;
use sys_core::ifeo::IfeoStatus;
use sys_core::inspector::{
    FileLockerInfo, HandleScanResult, MemoryMapResult, ModuleInfo, PebInfo, SocketEntry,
    ThreadCpuSample, ThreadInfo, TokenInfo,
};
use sys_core::process::{ProcessKey, ProcessSortColumn};
use sys_core::service_ipc::ServiceInfo as HelperServiceInfo;
use sys_core::snapshot::SystemSnapshot;

use crate::process_model::UiSortColumn;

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
    /// Only the current request owns a strong reference. Dropping it cancels the worker.
    pub(super) handle_scan: Option<Arc<()>>,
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
        self.release_handles();
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.target_key = key;
        self.peb = LoadState::Idle;
        self.token = LoadState::Idle;
        self.threads = LoadState::Idle;
        self.prev_thread_sample = None;
        self.modules = LoadState::Idle;
        self.modules_sig_verifying = false;
        self.sockets = LoadState::Idle;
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
        self.release_handles();
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.threads = LoadState::Idle;
        self.prev_thread_sample = None;
        self.modules = LoadState::Idle;
        self.modules_sig_verifying = false;
        self.sockets = LoadState::Idle;
        self.memory_map = LoadState::Idle;
    }

    /// Releases the Threads payload when switching away from the Threads tab.
    pub fn release_threads(&mut self) {
        self.threads_gen = self.threads_gen.wrapping_add(1);
        self.threads = LoadState::Idle;
        self.prev_thread_sample = None;
    }

    /// Releases the Modules payload when switching away from the Modules tab.
    pub fn release_modules(&mut self) {
        self.modules_gen = self.modules_gen.wrapping_add(1);
        self.modules = LoadState::Idle;
        self.modules_sig_verifying = false;
    }

    /// Releases the Network sockets payload when switching away from the Network tab.
    pub fn release_sockets(&mut self) {
        self.sockets_gen = self.sockets_gen.wrapping_add(1);
        self.sockets = LoadState::Idle;
    }

    /// Releases the Handles payload when switching away from the Handles tab.
    pub fn release_handles(&mut self) {
        self.next_handles_gen();
        self.handles = LoadState::Idle;
    }

    /// Releases the Virtual Memory Map payload when switching away from the Memory tab.
    pub fn release_memory(&mut self) {
        self.memory_gen = self.memory_gen.wrapping_add(1);
        self.memory_map = LoadState::Idle;
    }

    /// Releases every cached inspector payload (including Overview PEB/Token) back to `Idle`
    /// and invalidates all in-flight per-tab requests.
    pub fn release_all_payloads(&mut self) {
        self.overview_gen = self.overview_gen.wrapping_add(1);
        self.peb = LoadState::Idle;
        self.token = LoadState::Idle;
        self.env_expanded = false;
        self.privs_expanded = false;
        self.release_heavy_payloads();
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
        self.handle_scan = None;
        self.handles_gen = self.handles_gen.wrapping_add(1);
        self.handles_gen
    }

    pub(super) fn begin_handle_scan(&mut self) -> Option<(u64, Weak<()>)> {
        if matches!(self.handles, LoadState::Loading) {
            return None;
        }
        let generation = self.next_handles_gen();
        self.handles = LoadState::Loading;
        let owner = self.handle_scan.insert(Arc::new(()));
        Some((generation, Arc::downgrade(owner)))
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
    pub(crate) fn sync_from(&mut self, snap: &SystemSnapshot) {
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

/// Snapshot of IFEO replacement and optional `rustmgr-svc` helper service status gathered off-UI.
pub(crate) struct SystemIntegrationSnapshot {
    pub(crate) ifeo: IfeoStatus,
    pub(crate) service_info: HelperServiceInfo,
    pub(crate) service_connected: bool,
}

pub(crate) enum IntegrationActionOutcome {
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
