//! System telemetry collectors and rolling history buffers.

pub mod ring_buffer;

pub use ring_buffer::{DEFAULT_HISTORY_CAPACITY, RingBuffer};
