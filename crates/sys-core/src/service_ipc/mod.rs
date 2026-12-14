//! Shared Helper Service IPC protocol, bounded Named Pipe client, and Windows SCM
//! lifecycle manager for the optional `rustmgr-svc` privileged helper service.
//!
//! All APIs in this module are synchronous helpers with bounded timeouts designed to run
//! on background worker threads — never directly on the UI thread.

mod client;
mod protocol;
mod scm;
#[cfg(test)]
mod tests;

pub use client::{ServiceClient, is_service_reachable};
pub use protocol::{
    ElevatedProcessInspection, ServiceRequest, ServiceResponse, decode_frame_length,
    decode_frame_payload, encode_frame, error_response_from_sys_error, read_frame,
    sys_error_from_response, write_frame,
};
pub use scm::{
    ServiceInfo, ServiceState, helper_service_exe_path, install_and_start_service,
    query_service_info, query_service_state, start_service, stop_service, uninstall_service,
};

use std::time::Duration;

pub const SERVICE_NAME: &str = "rustmgr-svc";
/// Human-readable display name registered in Windows Services (`services.msc`).
pub const SERVICE_DISPLAY_NAME: &str = "rustmgr Helper Service";
/// Service description stored via `ChangeServiceConfig2W(SERVICE_CONFIG_DESCRIPTION)`.
pub const SERVICE_DESCRIPTION: &str = "Optional elevated helper service for rustmgr enabling UAC-free process control, deep inspection, and reversible Task Manager replacement.";
/// Expected executable file name for the helper service binary next to `rustmgr.exe`.
pub const SERVICE_BINARY_NAME: &str = "rustmgr-svc.exe";
/// Expected executable file name for the desktop UI binary next to `rustmgr-svc.exe`.
pub const APP_BINARY_NAME: &str = "rustmgr.exe";
/// Hardened Named Pipe path exposed by `rustmgr-svc`.
pub const SERVICE_PIPE_NAME: &str = r"\\.\pipe\rustmgr_svc_v1";

/// Maximum permitted length-prefixed JSON frame payload size (4 MiB).
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Default bounded connect timeout when opening the helper service Named Pipe.
pub const DEFAULT_PIPE_TIMEOUT: Duration = Duration::from_millis(400);
/// Default bounded request/response I/O timeout over an open helper service pipe.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Hard upper bound (in milliseconds) for a temporary server-side IFEO unhook lease.
pub const MAX_NATIVE_TASKMGR_WINDOW_MS: u32 = 5_000;
/// Default temporary IFEO unhook window requested by the interactive escape hatch.
pub const DEFAULT_NATIVE_TASKMGR_WINDOW_MS: u32 = 5_000;

/// Maximum time [`start_service`] / [`install_and_start_service`] polls for `SERVICE_RUNNING`.
pub(super) const SERVICE_START_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
/// Maximum time [`stop_service`] / [`uninstall_service`] polls for `SERVICE_STOPPED`.
pub(super) const SERVICE_STOP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Polling interval when waiting on SCM state transitions.
pub(super) const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Structured error code for permission / privilege failures returned over service IPC.
pub const ERR_ACCESS_DENIED: &str = "access_denied";
/// Structured error code when refusing to modify or terminate a critical Windows process.
pub const ERR_PROTECTED_PROCESS: &str = "protected_process";
/// Structured error code for missing targets (exited PID, missing registry key, etc.).
pub const ERR_NOT_FOUND: &str = "not_found";
/// Structured error code for malformed requests or invalid arguments.
pub const ERR_INVALID_INPUT: &str = "invalid_input";
/// Structured error code for timed-out operations.
pub const ERR_TIMEOUT: &str = "timeout";
/// Structured error code for unexpected OS / internal errors.
pub const ERR_INTERNAL: &str = "internal";

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::error::{Result, SysError};
    pub use crate::ifeo::IfeoStatus;
    pub use crate::inspector::{PebInfo, TokenInfo};
    pub use crate::process::types::ProcessPriority;
    pub use crate::win32::handle::{OwnedHandle, OwnedScHandle};
    pub use crate::win32::privilege::normalize_shell_exe_path;
    pub use crate::win32::strings::to_wide_null;
    pub use serde::de::DeserializeOwned;
    pub use serde::{Deserialize, Serialize};
    pub use std::ffi::c_void;
    pub use std::io::{ErrorKind, Read, Write};
    pub use std::mem::{size_of, zeroed};
    pub use std::path::{Path, PathBuf};
    pub use std::ptr::{null, null_mut};
    pub use std::time::{Duration, Instant};
    pub use tracing::warn;
    pub use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
        ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, GENERIC_READ, GENERIC_WRITE,
        GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
    };
    pub use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    pub use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    pub use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, ControlService, CreateServiceW, DeleteService,
        OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
        SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
        SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP,
        SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
        SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
        SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
    };
    pub use windows_sys::Win32::System::Threading::{
        CreateEventW, ResetEvent, WaitForSingleObject,
    };
}
