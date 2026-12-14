//! Overlapped hardened Named Pipe server (`\\.\pipe\rustmgr_svc_v1`) and
//! server-side timed IFEO escape-hatch auto-restore watchdog.

mod pipe;
#[cfg(test)]
pub(crate) mod tests;
mod watchdog;

pub use pipe::ServiceServer;
pub use watchdog::IfeoWatchdog;

use std::time::Duration;

/// Kernel buffer hint for the duplex Named Pipe (larger frames up to `MAX_FRAME_BYTES` stream across chunks).
pub(super) const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

/// Maximum time the server waits for a verified client to finish sending a request frame.
pub(super) const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum time the server waits for a verified client to drain a response frame.
pub(super) const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(3);

/// Brief idle wait after sending a response so the client cleanly reads the full buffer and
/// closes the pipe (`ERROR_BROKEN_PIPE`) before `DisconnectNamedPipe` tears it down.
pub(super) const CLIENT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Hard upper bound on sequential requests over a single client pipe connection.
pub(super) const MAX_REQUESTS_PER_CONNECTION: usize = 16;

/// Minimum allowed temporary IFEO escape-hatch unhook window in production (ms).
pub const MIN_UNHOOK_WINDOW_MS: u32 = 250;

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::handlers::RequestHandler;
    pub use crate::scm::ShutdownSignal;
    pub use crate::security::{ClientPolicy, PipeSecurityAttributes, VerifiedClient};
    pub use parking_lot::{Condvar, Mutex};
    pub use std::mem::zeroed;
    pub use std::ptr::{null, null_mut};
    pub use std::sync::Arc;
    pub use std::sync::atomic::{AtomicU64, Ordering};
    pub use std::thread::{self, JoinHandle};
    pub use std::time::{Duration, Instant};
    pub use sys_core::error::{Result, SysError};
    pub use sys_core::ifeo::IfeoUnhookGuard;
    pub use sys_core::service_ipc::{
        MAX_NATIVE_TASKMGR_WINDOW_MS, ServiceRequest, decode_frame_length, decode_frame_payload,
        encode_frame, error_response_from_sys_error,
    };
    pub use sys_core::win32::handle::OwnedHandle;
    pub use sys_core::win32::strings::to_wide_null;
    pub use tracing::{debug, info, warn};
    pub use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_CONNECTED, GetLastError, WAIT_OBJECT_0,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        WriteFile,
    };
    pub use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    pub use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    pub use windows_sys::Win32::System::Threading::{
        CreateEventW, INFINITE, ResetEvent, WaitForMultipleObjects,
    };
}
