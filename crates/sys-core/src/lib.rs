//! `sys-core` — Zero-GUI Windows telemetry, process management, deep inspection,
//! and IFEO / native Task Manager escape hatch engine for `rustmgr`.

pub mod error;
pub mod failover;
pub mod ifeo;
pub mod inspector;
pub mod poller;
pub mod process;
pub mod service_ipc;
pub mod services;
pub mod single_instance;
pub mod snapshot;
pub mod startup;
pub mod telemetry;
pub mod win32;

/// Crate version string.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use error::{Result, SysError};
pub use poller::{PollerConfig, SnapshotProducer, TelemetryPoller};
pub use single_instance::{IpcCommand, SingleInstanceGuard, SingleInstanceOutcome};
pub use snapshot::SystemSnapshot;
pub use telemetry::RingBuffer;
