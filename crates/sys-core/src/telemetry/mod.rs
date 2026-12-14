//! System telemetry collectors (CPU, RAM, Disk, Network, GPU) and rolling history buffers.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod live;
pub mod memory;
pub mod network;
pub mod ring_buffer;

pub use crate::poller::CollectorDemand;
pub use cpu::{CpuCollector, CpuStaticInfo, CpuTelemetry};
pub use disk::{DiskCollector, DiskTelemetry, LogicalVolumeInfo, PhysicalDiskTelemetry};
pub use gpu::{GpuAdapterTelemetry, GpuCollector, GpuTelemetry};
pub use live::{
    AppHistoryEntry, DiskDeviceHistory, LiveSystemCollector, NetworkDeviceHistory,
    PerformanceHistory,
};
pub use memory::{MemoryTelemetry, collect_memory_telemetry};
pub use network::{NetworkCollector, NetworkInterfaceTelemetry, NetworkTelemetry};
pub use ring_buffer::{DEFAULT_HISTORY_CAPACITY, RingBuffer};
