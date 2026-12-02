//! Rolling performance history and live [`SnapshotProducer`] combining all telemetry collectors.

use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::poller::{PollerConfig, SnapshotProducer, TelemetryPoller};
use crate::process::ProcessCollector;
use crate::snapshot::SystemSnapshot;
use crate::telemetry::cpu::CpuCollector;
use crate::telemetry::disk::DiskCollector;
use crate::telemetry::gpu::GpuCollector;
use crate::telemetry::memory::collect_memory_telemetry;
use crate::telemetry::network::NetworkCollector;
use crate::telemetry::ring_buffer::{DEFAULT_HISTORY_CAPACITY, RingBuffer};

/// Rolling 60-sample performance histories for graphs & sparklines.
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
        }
    }
}

/// Complete live Windows telemetry collector implementing [`SnapshotProducer`].
pub struct LiveSystemCollector {
    processes: ProcessCollector,
    cpu: CpuCollector,
    disk: DiskCollector,
    network: NetworkCollector,
    gpu: GpuCollector,
    history: PerformanceHistory,
}

impl LiveSystemCollector {
    /// Initializes all live Windows collectors with the default 60-second ring-buffer capacity.
    #[must_use]
    pub fn new() -> Self {
        Self::with_history_capacity(DEFAULT_HISTORY_CAPACITY)
    }

    /// Initializes all live Windows collectors with a custom history ring-buffer capacity.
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
            history: PerformanceHistory::with_capacity(history_capacity, cores),
        }
    }
}

impl Default for LiveSystemCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotProducer for LiveSystemCollector {
    fn collect_next(&mut self, next_sequence: u64) -> Result<SystemSnapshot> {
        let start = Instant::now();
        let processes = self.processes.collect()?;
        let cpu = self.cpu.collect()?;
        let memory = collect_memory_telemetry()?;
        let disk = self.disk.collect();
        let network = self.network.collect().unwrap_or_default();
        let gpu = self.gpu.collect();

        // Update rolling history ring buffers.
        self.history.cpu_total.push(cpu.total_percent);
        if self.history.cpu_per_core.len() != cpu.per_core_percent.len() {
            let cap = self.history.cpu_total.capacity();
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
            history: self.history.clone(),
        })
    }
}

impl TelemetryPoller {
    /// Convenience constructor starting a background poller backed by [`LiveSystemCollector`].
    pub fn start_live(config: PollerConfig) -> Result<Self> {
        Self::start(LiveSystemCollector::new(), config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn live_poller_collects_full_system_snapshot_and_updates_history() {
        let poller = TelemetryPoller::start_live(PollerConfig {
            interval: Duration::from_millis(120),
            start_paused: false,
            on_snapshot: None,
        })
        .expect("live poller must start");

        thread::sleep(Duration::from_millis(320));
        let snap = poller.snapshot();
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
}
