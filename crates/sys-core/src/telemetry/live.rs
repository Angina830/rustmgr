//! Rolling performance history and live [`SnapshotProducer`] combining all telemetry collectors.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::poller::{CollectorDemand, PollerConfig, SnapshotProducer, TelemetryPoller};
use crate::process::collector::reconcile_process_cpu_with_system;
use crate::process::{ProcessCollector, ProcessInfo, ProcessKey};
use crate::snapshot::SystemSnapshot;
use crate::telemetry::cpu::CpuCollector;
use crate::telemetry::disk::{DiskCollector, DiskTelemetry};
use crate::telemetry::gpu::{GpuCollector, GpuTelemetry};
use crate::telemetry::memory::collect_memory_telemetry;
use crate::telemetry::network::{NetworkCollector, NetworkTelemetry};
use crate::telemetry::ring_buffer::{DEFAULT_HISTORY_CAPACITY, RingBuffer};
use crate::win32::privilege::trim_process_working_set;

/// Maximum number of distinct executables tracked in session App History.
const MAX_APP_HISTORY_ENTRIES: usize = 512;

/// Rolling per-physical-disk telemetry history.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskDeviceHistory {
    pub active_percent: RingBuffer<f32>,
    pub read_bytes_per_sec: RingBuffer<u64>,
    pub write_bytes_per_sec: RingBuffer<u64>,
}

impl DiskDeviceHistory {
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            active_percent: RingBuffer::new(capacity),
            read_bytes_per_sec: RingBuffer::new(capacity),
            write_bytes_per_sec: RingBuffer::new(capacity),
        }
    }
}

/// Rolling per-network-interface telemetry history.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetworkDeviceHistory {
    pub recv_bytes_per_sec: RingBuffer<u64>,
    pub sent_bytes_per_sec: RingBuffer<u64>,
}

impl NetworkDeviceHistory {
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            recv_bytes_per_sec: RingBuffer::new(capacity),
            sent_bytes_per_sec: RingBuffer::new(capacity),
        }
    }
}

/// Cumulative resource usage record per application/executable for the App History view.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppHistoryEntry {
    pub app_key: String,
    pub display_name: String,
    pub image_name: String,
    pub exe_path: Option<PathBuf>,
    /// Cumulative CPU time across all instances (in milliseconds).
    pub total_cpu_ms: u64,
    /// Cumulative bytes read from storage/I/O.
    pub total_read_bytes: u64,
    /// Cumulative bytes written to storage/I/O.
    pub total_write_bytes: u64,
    /// Peak combined private memory observed across active instances.
    pub peak_memory_bytes: u64,
    /// Number of currently running instances (`0` if app exited during session).
    pub active_instances: u32,
}

/// Rolling 60-interval performance histories for graphs & sparklines (system-wide + per-device).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PerformanceHistory {
    pub cpu_total: RingBuffer<f32>,
    pub cpu_per_core: Vec<RingBuffer<f32>>,
    pub memory_percent: RingBuffer<f32>,
    pub disk_active_percent: RingBuffer<f32>,
    pub disk_throughput_bytes_per_sec: RingBuffer<u64>,
    pub network_recv_bytes_per_sec: RingBuffer<u64>,
    pub network_sent_bytes_per_sec: RingBuffer<u64>,
    pub gpu_percent: RingBuffer<f32>,
    /// Per-physical-disk rolling histories keyed by `PhysicalDiskTelemetry::name`.
    #[serde(default)]
    pub disks: FxHashMap<String, DiskDeviceHistory>,
    /// Per-network-adapter rolling histories keyed by `NetworkInterfaceTelemetry::interface_luid`.
    #[serde(default)]
    pub networks: FxHashMap<u64, NetworkDeviceHistory>,
    /// Per-GPU-adapter rolling utilization histories keyed by `(luid_high, luid_low)`.
    #[serde(default)]
    pub gpus: FxHashMap<(i32, u32), RingBuffer<f32>>,
}

impl PerformanceHistory {
    /// Creates rolling history buffers with the given sample capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize, logical_cores: usize) -> Self {
        Self {
            cpu_total: RingBuffer::new(capacity),
            cpu_per_core: (0..logical_cores)
                .map(|_| RingBuffer::new(capacity))
                .collect(),
            memory_percent: RingBuffer::new(capacity),
            disk_active_percent: RingBuffer::new(capacity),
            disk_throughput_bytes_per_sec: RingBuffer::new(capacity),
            network_recv_bytes_per_sec: RingBuffer::new(capacity),
            network_sent_bytes_per_sec: RingBuffer::new(capacity),
            gpu_percent: RingBuffer::new(capacity),
            disks: FxHashMap::default(),
            networks: FxHashMap::default(),
            gpus: FxHashMap::default(),
        }
    }
}

#[derive(Default)]
struct AppHistoryTracker {
    entries: FxHashMap<String, AppHistoryEntry>,
    prev_proc_totals: FxHashMap<ProcessKey, (u64, u64, u64)>,
    /// Maps fallback lowercase image name -> canonical resolved `exe_path` key so
    /// when async metadata finishes resolving across one or more ticks, any orphaned
    /// name-keyed record merges cleanly into the canonical entry without leaving phantom
    /// `"Exited"` duplicates behind.
    name_to_path_key: FxHashMap<String, String>,
}

impl AppHistoryTracker {
    fn update(&mut self, processes: &[ProcessInfo]) -> Vec<AppHistoryEntry> {
        for entry in self.entries.values_mut() {
            entry.active_instances = 0;
        }

        let mut active_mem_by_app: FxHashMap<String, u64> = FxHashMap::default();
        let mut next_proc_totals: FxHashMap<ProcessKey, (u64, u64, u64)> =
            FxHashMap::with_capacity_and_hasher(processes.len(), Default::default());

        for proc in processes {
            if proc.pid == 0 || proc.pid == 4 {
                continue;
            }
            let key = proc.key();
            let fallback_name_key = proc.name.to_ascii_lowercase();
            let app_key =
                if let Some(path) = proc.metadata.as_deref().and_then(|m| m.exe_path.as_deref()) {
                    let path_key = path.to_string_lossy().to_ascii_lowercase();
                    if path_key != fallback_name_key {
                        self.name_to_path_key
                            .insert(fallback_name_key.clone(), path_key.clone());
                    }
                    path_key
                } else if let Some(known_path) = self.name_to_path_key.get(&fallback_name_key) {
                    known_path.clone()
                } else {
                    fallback_name_key.clone()
                };

            let cur_cpu_ms = proc.cpu_time_100ns / 10_000;
            let cur_read = proc.total_read_bytes;
            let cur_write = proc.total_write_bytes;

            let (d_cpu_ms, d_read, d_write) =
                if let Some(&(p_cpu, p_read, p_write)) = self.prev_proc_totals.get(&key) {
                    (
                        cur_cpu_ms.saturating_sub(p_cpu),
                        cur_read.saturating_sub(p_read),
                        cur_write.saturating_sub(p_write),
                    )
                } else {
                    // First time seeing this running process: seed its already-accumulated totals.
                    (cur_cpu_ms, cur_read, cur_write)
                };
            next_proc_totals.insert(key, (cur_cpu_ms, cur_read, cur_write));

            let mem_sum = active_mem_by_app.entry(app_key.clone()).or_insert(0);
            *mem_sum = mem_sum.saturating_add(proc.memory_private_bytes);

            let entry = self
                .entries
                .entry(app_key.clone())
                .or_insert_with(|| AppHistoryEntry {
                    app_key: app_key.clone(),
                    display_name: proc.display_name().to_string(),
                    image_name: proc.name.to_string(),
                    exe_path: proc.metadata.as_deref().and_then(|m| m.exe_path.clone()),
                    ..AppHistoryEntry::default()
                });
            if entry.display_name.eq_ignore_ascii_case(&entry.image_name) {
                let disp = proc.display_name();
                if !disp.eq_ignore_ascii_case(&proc.name) {
                    entry.display_name = disp.to_string();
                }
            }
            if entry.exe_path.is_none() {
                entry.exe_path = proc.metadata.as_deref().and_then(|m| m.exe_path.clone());
            }
            entry.total_cpu_ms = entry.total_cpu_ms.saturating_add(d_cpu_ms);
            entry.total_read_bytes = entry.total_read_bytes.saturating_add(d_read);
            entry.total_write_bytes = entry.total_write_bytes.saturating_add(d_write);
            entry.active_instances = entry.active_instances.saturating_add(1);
        }

        // Merge any fallback name-keyed records into their resolved canonical exe_path entry
        // once no active process remains under the fallback key.
        let merge_pairs: Vec<(String, String)> = self
            .name_to_path_key
            .iter()
            .filter(|(old_key, new_key)| {
                self.entries
                    .get(*old_key)
                    .is_some_and(|e| e.active_instances == 0)
                    && self.entries.contains_key(*new_key)
            })
            .map(|(o, n)| (o.clone(), n.clone()))
            .collect();
        for (old_key, new_key) in merge_pairs {
            if let Some(old_entry) = self.entries.remove(&old_key)
                && let Some(new_entry) = self.entries.get_mut(&new_key)
            {
                new_entry.total_cpu_ms = new_entry
                    .total_cpu_ms
                    .saturating_add(old_entry.total_cpu_ms);
                new_entry.total_read_bytes = new_entry
                    .total_read_bytes
                    .saturating_add(old_entry.total_read_bytes);
                new_entry.total_write_bytes = new_entry
                    .total_write_bytes
                    .saturating_add(old_entry.total_write_bytes);
                new_entry.peak_memory_bytes =
                    new_entry.peak_memory_bytes.max(old_entry.peak_memory_bytes);
            }
        }

        for (app_key, mem_sum) in active_mem_by_app {
            if let Some(entry) = self.entries.get_mut(&app_key) {
                entry.peak_memory_bytes = entry.peak_memory_bytes.max(mem_sum);
            }
        }

        self.prev_proc_totals = next_proc_totals;

        // Enforce strict upper bound so exited processes cannot grow memory unboundedly.
        if self.entries.len() > MAX_APP_HISTORY_ENTRIES {
            self.entries.retain(|_, e| e.active_instances > 0);
            self.name_to_path_key
                .retain(|_, path_key| self.entries.contains_key(path_key));
        }

        let mut list: Vec<AppHistoryEntry> = self.entries.values().cloned().collect();
        list.sort_by(|a, b| {
            b.total_cpu_ms
                .cmp(&a.total_cpu_ms)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        list
    }
}

/// Complete live Windows telemetry collector implementing [`SnapshotProducer`].
pub struct LiveSystemCollector {
    processes: ProcessCollector,
    cpu: CpuCollector,
    disk: DiskCollector,
    network: NetworkCollector,
    gpu: GpuCollector,
    demand: CollectorDemand,
    history: PerformanceHistory,
    app_history: Option<AppHistoryTracker>,
    empty_history: Arc<PerformanceHistory>,
    empty_app_history: Arc<[AppHistoryEntry]>,
}

impl LiveSystemCollector {
    /// Initializes all live Windows collectors synchronously (including PDH setup).
    ///
    /// For zero-stall cold startup, prefer [`Self::new_fast`] or [`TelemetryPoller::start_live`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_history_capacity(DEFAULT_HISTORY_CAPACITY + 2)
    }

    /// Initializes all live Windows collectors with minimal default Processes-tab demand
    /// (`cpu_pdh: false`, `disk_pdh: false`, `gpu_dxgi: false`, `perf_history: false`,
    /// `app_history: false`), spawning zero eager PDH initialization threads at startup.
    #[must_use]
    pub fn new_fast() -> Self {
        Self::with_history_capacity_fast(DEFAULT_HISTORY_CAPACITY + 2)
    }

    /// Initializes all live Windows collectors synchronously with a custom history capacity.
    #[must_use]
    pub fn with_history_capacity(history_capacity: usize) -> Self {
        let cpu = CpuCollector::new();
        let cores = cpu.static_info().logical_processors as usize;
        Self {
            processes: ProcessCollector::new(),
            cpu,
            disk: DiskCollector::new(),
            network: NetworkCollector::new(),
            gpu: GpuCollector::new(),
            demand: CollectorDemand {
                minimized: false,
                cpu_pdh: true,
                disk_pdh: true,
                gpu_pdh: true,
                gpu_dxgi: true,
                network: true,
                perf_history: true,
                app_history: true,
            },
            history: PerformanceHistory::with_capacity(history_capacity, cores),
            app_history: Some(AppHistoryTracker::default()),
            empty_history: Arc::new(PerformanceHistory::default()),
            empty_app_history: Arc::from([]),
        }
    }

    /// Initializes live collectors with custom history capacity and deferred lazy PDH/DXGI init.
    #[must_use]
    pub fn with_history_capacity_fast(history_capacity: usize) -> Self {
        let cpu = CpuCollector::new_deferred();
        let cores = cpu.static_info().logical_processors as usize;

        Self {
            processes: ProcessCollector::new(),
            cpu,
            disk: DiskCollector::new_deferred(),
            network: NetworkCollector::new(),
            gpu: GpuCollector::new_deferred(),
            demand: CollectorDemand::processes_default(true, true),
            history: PerformanceHistory::with_capacity(history_capacity, cores),
            app_history: None,
            empty_history: Arc::new(PerformanceHistory::default()),
            empty_app_history: Arc::from([]),
        }
    }

    /// Returns the currently active [`CollectorDemand`] flags.
    #[must_use]
    pub const fn demand(&self) -> CollectorDemand {
        self.demand
    }
}

impl Default for LiveSystemCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotProducer for LiveSystemCollector {
    fn on_explicit_refresh(&mut self) {
        self.processes.invalidate_eco_cache();
        self.disk.invalidate_volume_cache();
    }

    fn on_demand_changed(&mut self, demand: CollectorDemand) {
        let prev = self.demand;
        self.demand = demand;

        if demand.minimized || !demand.cpu_pdh {
            self.cpu.release_pdh();
        }
        if demand.minimized || !demand.disk_pdh {
            self.disk.release_pdh();
        }
        if demand.minimized || !demand.gpu_pdh {
            self.gpu.release_pdh();
        }
        if demand.minimized || !demand.gpu_dxgi {
            self.gpu.release_dxgi();
        }
        if demand.minimized || !demand.app_history {
            self.app_history = None;
        }
        if demand.minimized && !prev.minimized {
            self.processes.shrink_for_idle();
            trim_process_working_set();
        }
    }

    fn collect_next(&mut self, next_sequence: u64) -> Result<SystemSnapshot> {
        let start = Instant::now();

        if self.demand.minimized {
            self.cpu.release_pdh();
            self.disk.release_pdh();
            self.gpu.release_pdh();
            self.gpu.release_dxgi();
            self.app_history = None;

            let cpu = self.cpu.collect()?;
            let memory = collect_memory_telemetry()?;
            return Ok(SystemSnapshot {
                sequence: next_sequence,
                captured_at: SystemTime::now(),
                collection_duration: start.elapsed(),
                processes: Vec::new(),
                cpu,
                memory,
                disk: DiskTelemetry::default(),
                network: NetworkTelemetry::default(),
                gpu: GpuTelemetry::default(),
                history: Arc::clone(&self.empty_history),
                app_history: Arc::clone(&self.empty_app_history),
            });
        }

        if self.demand.cpu_pdh {
            self.cpu.ensure_pdh();
        } else {
            self.cpu.release_pdh();
        }
        if self.demand.disk_pdh {
            self.disk.ensure_pdh();
        } else {
            self.disk.release_pdh();
        }
        if self.demand.gpu_pdh {
            self.gpu.ensure_pdh();
        } else {
            self.gpu.release_pdh();
        }
        if self.demand.gpu_dxgi {
            self.gpu.ensure_dxgi();
        } else {
            self.gpu.release_dxgi();
        }

        let mut processes = self.processes.collect()?;
        let cpu = self.cpu.collect()?;
        reconcile_process_cpu_with_system(&mut processes, cpu.total_percent);
        let memory = collect_memory_telemetry()?;
        let disk = self.disk.collect();
        let network = if self.demand.network {
            self.network.collect().unwrap_or_default()
        } else {
            NetworkTelemetry::default()
        };
        let gpu = if self.demand.gpu_pdh || self.demand.gpu_dxgi {
            self.gpu.collect_with_options(self.demand.gpu_dxgi)
        } else {
            GpuTelemetry::default()
        };
        let app_history = if self.demand.app_history {
            let tracker = self
                .app_history
                .get_or_insert_with(AppHistoryTracker::default);
            Arc::from(tracker.update(&processes))
        } else {
            self.app_history = None;
            Arc::clone(&self.empty_app_history)
        };

        let cap = self.history.cpu_total.capacity();

        // Update system-wide rolling history ring buffers.
        self.history.cpu_total.push(cpu.total_percent);
        if self.history.cpu_per_core.len() != cpu.per_core_percent.len() {
            self.history.cpu_per_core = (0..cpu.per_core_percent.len())
                .map(|_| RingBuffer::new(cap))
                .collect();
        }
        for (rb, &val) in self
            .history
            .cpu_per_core
            .iter_mut()
            .zip(cpu.per_core_percent.iter())
        {
            rb.push(val);
        }
        self.history.memory_percent.push(memory.usage_percent);
        self.history
            .disk_active_percent
            .push(disk.total_active_percent);
        self.history.disk_throughput_bytes_per_sec.push(
            disk.total_read_bytes_per_sec
                .saturating_add(disk.total_write_bytes_per_sec),
        );
        self.history
            .network_recv_bytes_per_sec
            .push(network.total_recv_bytes_per_sec);
        self.history
            .network_sent_bytes_per_sec
            .push(network.total_sent_bytes_per_sec);
        self.history.gpu_percent.push(gpu.overall_percent);

        // Update per-disk rolling history & prune removed drives.
        let mut active_disks: FxHashSet<String> = FxHashSet::default();
        for d in &disk.disks {
            active_disks.insert(d.name.clone());
            let entry = self
                .history
                .disks
                .entry(d.name.clone())
                .or_insert_with(|| DiskDeviceHistory::with_capacity(cap));
            entry.active_percent.push(d.active_percent);
            entry.read_bytes_per_sec.push(d.read_bytes_per_sec);
            entry.write_bytes_per_sec.push(d.write_bytes_per_sec);
        }
        self.history.disks.retain(|k, _| active_disks.contains(k));

        // Update per-network-interface rolling history & prune removed adapters.
        let mut active_nets: FxHashSet<u64> = FxHashSet::default();
        for ad in &network.interfaces {
            active_nets.insert(ad.interface_luid);
            let entry = self
                .history
                .networks
                .entry(ad.interface_luid)
                .or_insert_with(|| NetworkDeviceHistory::with_capacity(cap));
            entry.recv_bytes_per_sec.push(ad.recv_bytes_per_sec);
            entry.sent_bytes_per_sec.push(ad.sent_bytes_per_sec);
        }
        self.history.networks.retain(|k, _| active_nets.contains(k));

        // Update per-GPU rolling history & prune removed GPUs.
        let mut active_gpus: FxHashSet<(i32, u32)> = FxHashSet::default();
        for g in &gpu.adapters {
            let luid = (g.luid_high, g.luid_low);
            active_gpus.insert(luid);
            let entry = self
                .history
                .gpus
                .entry(luid)
                .or_insert_with(|| RingBuffer::new(cap));
            entry.push(g.overall_percent);
        }
        self.history.gpus.retain(|k, _| active_gpus.contains(k));

        let history = if self.demand.perf_history {
            Arc::new(self.history.clone())
        } else {
            Arc::clone(&self.empty_history)
        };

        Ok(SystemSnapshot {
            sequence: next_sequence,
            captured_at: SystemTime::now(),
            collection_duration: start.elapsed(),
            processes,
            cpu,
            memory,
            disk,
            network,
            gpu,
            history,
            app_history,
        })
    }
}

impl TelemetryPoller {
    /// Convenience constructor starting a background poller backed by a non-blocking
    /// [`LiveSystemCollector::new_fast`] built entirely on the background thread.
    pub fn start_live(config: PollerConfig) -> Result<Self> {
        Self::start_live_with_demand(config, CollectorDemand::default())
    }

    /// Apply visibility before the first sample. The poller takes that sample before
    /// reading control messages, so a later set_demand cannot prevent eager PDH setup.
    pub fn start_live_with_demand(config: PollerConfig, demand: CollectorDemand) -> Result<Self> {
        Self::start_with_factory(
            move || {
                let mut collector = LiveSystemCollector::new_fast();
                collector.on_demand_changed(demand);
                collector
            },
            config,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn initial_demand_applies_before_first_snapshot() {
        let (tx, rx) = std::sync::mpsc::channel();
        let poller = TelemetryPoller::start_live_with_demand(
            PollerConfig {
                interval: Duration::from_secs(60),
                warmup_interval: None,
                start_paused: false,
                on_snapshot: Some(Arc::new(move || {
                    let _ = tx.send(());
                })),
            },
            CollectorDemand::performance(),
        )
        .unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let first = poller.snapshot();
        assert_eq!(first.sequence, 1);
        assert_eq!(first.history.cpu_total.len(), 1);
        poller.set_demand(CollectorDemand::processes_default(false, false));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let next = poller.snapshot();
        assert_eq!(next.sequence, 2);
        assert!(next.history.cpu_total.is_empty());
    }

    #[test]
    fn live_poller_collects_full_system_snapshot_and_updates_history() {
        let poller = TelemetryPoller::start_live(PollerConfig {
            interval: Duration::from_millis(120),
            warmup_interval: None,
            start_paused: false,
            on_snapshot: None,
        })
        .expect("live poller must start");
        poller.set_demand(CollectorDemand::performance());

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut snap = poller.snapshot();
        while Instant::now() < deadline && (snap.sequence < 2 || snap.history.cpu_total.len() < 2) {
            thread::sleep(Duration::from_millis(40));
            snap = poller.snapshot();
        }
        assert!(
            snap.sequence >= 2,
            "expected >=2 live snapshots, got {}",
            snap.sequence
        );
        assert!(snap.processes.len() > 10);
        assert!(snap.memory.total_physical_bytes > 0);
        assert!(!snap.cpu.per_core_percent.is_empty());
        assert!(snap.history.cpu_total.len() >= 2);
        assert_eq!(
            snap.history.cpu_per_core.len(),
            snap.cpu.per_core_percent.len()
        );
    }

    #[test]
    fn app_history_merges_name_key_when_exe_path_metadata_resolves() {
        use crate::process::{ProcessCategory, ProcessMetadata, ProcessStatus};
        use std::sync::Arc;

        let mut tracker = AppHistoryTracker::default();

        // Tick 1: process seen before async metadata resolves exe_path.
        let mut proc = ProcessInfo {
            pid: 9492,
            parent_pid: 100,
            create_time_100ns: 12345,
            session_id: 1,
            name: Arc::from("explorer.exe"),
            cpu_percent: 1.0,
            cpu_time_100ns: 42_000_000_000, // 4200s
            memory_private_bytes: 50_000_000,
            memory_working_set_bytes: 80_000_000,
            memory_peak_working_set_bytes: 90_000_000,
            memory_commit_bytes: 60_000_000,
            page_fault_count: 0,
            disk_read_bytes_per_sec: 0,
            disk_write_bytes_per_sec: 0,
            disk_other_bytes_per_sec: 0,
            total_read_bytes: 1_000_000,
            total_write_bytes: 500_000,
            handle_count: 100,
            thread_count: 10,
            base_priority: 8,
            status: ProcessStatus::Running,
            has_visible_window: true,
            category: ProcessCategory::App,
            username: Some(Arc::from("zakur")),
            is_elevated: Some(false),
            metadata: None,
        };

        let tick1 = tracker.update(std::slice::from_ref(&proc));
        assert_eq!(tick1.len(), 1);
        assert_eq!(tick1[0].active_instances, 1);
        assert_eq!(tick1[0].total_cpu_ms, 4_200_000);

        // Tick 2: metadata resolves exe_path & FileDescription, CPU advances by +500ms.
        proc.cpu_time_100ns += 5_000_000;
        proc.total_read_bytes += 250_000;
        proc.metadata = Some(Arc::new(ProcessMetadata {
            exe_path: Some(PathBuf::from(r"C:\Windows\explorer.exe")),
            file_description: Some("Windows Explorer".to_string()),
            ..ProcessMetadata::default()
        }));

        let tick2 = tracker.update(std::slice::from_ref(&proc));
        // Must have EXACTLY 1 active entry with merged totals (no phantom "Exited" duplicate!).
        assert_eq!(tick2.len(), 1, "expected 1 merged entry, got {tick2:?}");
        assert_eq!(tick2[0].active_instances, 1);
        assert_eq!(tick2[0].total_cpu_ms, 4_200_500);
        assert_eq!(tick2[0].total_read_bytes, 1_250_000);
        assert_eq!(tick2[0].display_name, "Windows Explorer");
    }

    #[test]
    fn fast_collector_initializes_without_blocking_and_collects_immediately() {
        let t0 = Instant::now();
        let mut collector = LiveSystemCollector::new_fast();
        let ctor_elapsed = t0.elapsed();
        let snap1 = collector.collect_next(1).expect("first fast tick");
        assert!(snap1.processes.len() > 10);
        assert!(snap1.memory.total_physical_bytes > 0);
        assert!(!snap1.cpu.per_core_percent.is_empty());
        assert!(
            ctor_elapsed < Duration::from_millis(200),
            "deferred constructor should not block on PDH: {ctor_elapsed:?}"
        );

        // Second tick should also succeed cleanly.
        let snap2 = collector.collect_next(2).expect("second fast tick");
        assert!(snap2.processes.len() > 10);
    }

    #[test]
    fn collector_demand_constructors_and_lazy_minimized_transitions() {
        let def = CollectorDemand::default();
        assert_eq!(def, CollectorDemand::processes_default(true, true));
        assert!(!def.minimized);
        assert!(!def.cpu_pdh);
        assert!(!def.disk_pdh);
        assert!(def.gpu_pdh);
        assert!(!def.gpu_dxgi);
        assert!(def.network);
        assert!(!def.perf_history);
        assert!(!def.app_history);

        let no_cols = CollectorDemand::processes_default(false, false);
        assert!(!no_cols.gpu_pdh);
        assert!(!no_cols.network);

        let perf = CollectorDemand::performance();
        assert!(!perf.minimized);
        assert!(perf.cpu_pdh);
        assert!(perf.disk_pdh);
        assert!(perf.gpu_pdh);
        assert!(perf.gpu_dxgi);
        assert!(perf.network);
        assert!(perf.perf_history);
        assert!(!perf.app_history);

        let min = CollectorDemand::minimized();
        assert!(min.minimized);
        assert!(!min.cpu_pdh);
        assert!(!min.disk_pdh);
        assert!(!min.gpu_pdh);
        assert!(!min.gpu_dxgi);
        assert!(!min.network);
        assert!(!min.perf_history);
        assert!(!min.app_history);

        let mut collector = LiveSystemCollector::new_fast();
        assert!(collector.app_history.is_none());
        let s1 = collector.collect_next(1).expect("initial fast collect");
        assert!(collector.app_history.is_none());
        assert!(s1.app_history.is_empty());
        assert!(s1.history.cpu_total.is_empty());
        assert!(s1.gpu.adapters.is_empty());

        // Enable App History -> tracker lazily initializes and populates snapshot.
        let mut with_app_hist = CollectorDemand::processes_default(false, false);
        with_app_hist.app_history = true;
        collector.on_demand_changed(with_app_hist);
        let s2 = collector.collect_next(2).expect("app history collect");
        assert!(collector.app_history.is_some());
        assert!(!s2.app_history.is_empty());
        assert!(s2.network.interfaces.is_empty());

        // Disable App History -> tracker drops cleanly.
        collector.on_demand_changed(CollectorDemand::processes_default(false, false));
        assert!(collector.app_history.is_none());
        let s3 = collector.collect_next(3).expect("disabled app history");
        assert!(s3.app_history.is_empty());

        // Re-enable App History, then minimize -> drops tracker, skips processes, keeps CPU+RAM.
        collector.on_demand_changed(with_app_hist);
        let _ = collector.collect_next(4).expect("re-enabled app history");
        assert!(collector.app_history.is_some());

        collector.on_demand_changed(CollectorDemand::minimized());
        assert!(collector.app_history.is_none());
        let s_min = collector.collect_next(5).expect("minimized collect");
        assert!(s_min.processes.is_empty());
        assert!(s_min.app_history.is_empty());
        assert!(s_min.history.cpu_total.is_empty());
        assert!(s_min.memory.total_physical_bytes > 0);
        assert!(!s_min.cpu.per_core_percent.is_empty());
    }
}
