//! Immutable system snapshot published atomically by the background poller.
//!
//! UI frontends read `Arc<SystemSnapshot>` via lock-free atomic loads (`ArcSwap`)
//! and never block on Win32/NTAPI/PDH/DXGI calls.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::process::ProcessInfo;
use crate::telemetry::{
    AppHistoryEntry, CpuTelemetry, DiskTelemetry, GpuTelemetry, MemoryTelemetry, NetworkTelemetry,
    PerformanceHistory,
};

/// Immutable system-wide snapshot published atomically on each polling tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemSnapshot {
    /// Monotonically increasing sequence number incremented on each poll cycle.
    pub sequence: u64,
    /// Wall-clock timestamp when this snapshot was captured.
    pub captured_at: SystemTime,
    /// Elapsed time spent collecting this snapshot (for self-profiling).
    pub collection_duration: Duration,
    /// Full process list collected via `NtQuerySystemInformation(SystemProcessInformation)`.
    pub processes: Vec<ProcessInfo>,
    /// System-wide and per-core CPU metrics.
    pub cpu: CpuTelemetry,
    /// Physical, commit, cached, and kernel pool memory metrics.
    pub memory: MemoryTelemetry,
    /// Physical disk PDH activity/throughput and logical volume capacities.
    pub disk: DiskTelemetry,
    /// Per-interface and total network throughput.
    pub network: NetworkTelemetry,
    /// DXGI VRAM + PDH 3D/Copy/Video/Compute GPU metrics.
    pub gpu: GpuTelemetry,
    /// Rolling 60-interval history buffers for graphs and sparklines.
    pub history: Arc<PerformanceHistory>,
    /// Session-cumulative resource usage per application for the App History tab.
    #[serde(default)]
    pub app_history: Arc<[AppHistoryEntry]>,
}

impl SystemSnapshot {
    /// Creates an empty initial snapshot (sequence 0) before the first live tick completes.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            sequence: 0,
            captured_at: SystemTime::now(),
            collection_duration: Duration::ZERO,
            processes: Vec::new(),
            cpu: CpuTelemetry::default(),
            memory: MemoryTelemetry::default(),
            disk: DiskTelemetry::default(),
            network: NetworkTelemetry::default(),
            gpu: GpuTelemetry::default(),
            history: Arc::new(PerformanceHistory::default()),
            app_history: Arc::from([]),
        }
    }

    /// Wraps an empty snapshot in an [`Arc`].
    #[must_use]
    pub fn empty_arc() -> Arc<Self> {
        Arc::new(Self::empty())
    }
}

impl Default for SystemSnapshot {
    fn default() -> Self {
        Self::empty()
    }
}
