//! Immutable system snapshot published atomically by the background poller.
//!
//! UI frontends read `Arc<SystemSnapshot>` via lock-free atomic loads (`ArcSwap`)
//! and never block on Win32/NTAPI/PDH/DXGI calls.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::process::ProcessInfo;
use crate::telemetry::RingBuffer;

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
    /// Rolling total CPU utilization history (0.0..=100.0) for quick sparklines.
    pub cpu_history: RingBuffer<f32>,
    /// Rolling RAM utilization percentage history (0.0..=100.0).
    pub memory_history: RingBuffer<f32>,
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
            cpu_history: RingBuffer::default_history(),
            memory_history: RingBuffer::default_history(),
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
