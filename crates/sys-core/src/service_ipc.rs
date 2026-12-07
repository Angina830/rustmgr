//! Shared Helper Service IPC protocol, bounded Named Pipe client, and Windows SCM
//! lifecycle manager for the optional `rustmgr-svc` privileged helper service.
//!
//! All APIs in this module are synchronous helpers with bounded timeouts designed to run
//! on background worker threads — never directly on the UI thread.

use std::ffi::c_void;
use std::io::{ErrorKind, Read, Write};
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
    ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, GENERIC_READ, GENERIC_WRITE,
    GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
    SERVICE_ERROR_NORMAL, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::error::{Result, SysError};
use crate::ifeo::IfeoStatus;
use crate::inspector::{PebInfo, TokenInfo};
use crate::process::types::ProcessPriority;
use crate::win32::handle::{OwnedHandle, OwnedScHandle};
use crate::win32::privilege::normalize_shell_exe_path;
use crate::win32::strings::to_wide_null;

/// Windows Service Control Manager short name for the optional helper service.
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
const SERVICE_START_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
/// Maximum time [`stop_service`] / [`uninstall_service`] polls for `SERVICE_STOPPED`.
const SERVICE_STOP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Polling interval when waiting on SCM state transitions.
const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(100);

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

/// IPC request sent from `rustmgr.exe` to the optional `rustmgr-svc` helper service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceRequest {
    /// Health check returning the helper service version and PID.
    Ping,
    /// Query current IFEO `taskmgr.exe` status relative to the service's verified sibling `rustmgr.exe`.
    GetIfeoStatus,
    /// Register the verified sibling `rustmgr.exe` as the IFEO `taskmgr.exe` debugger.
    ///
    /// Deliberately accepts NO executable path parameter to prevent arbitrary-debugger LPE.
    EnableIfeo,
    /// Remove the IFEO `taskmgr.exe` `Debugger` value.
    ///
    /// When `force` is `false`, only removes the value if it currently points to sibling `rustmgr.exe`.
    DisableIfeo { force: bool },
    /// Temporarily unhook IFEO under a hard server-side watchdog timeout (capped at
    /// [`MAX_NATIVE_TASKMGR_WINDOW_MS`]) so the interactive `rustmgr.exe` client can spawn
    /// native `Taskmgr.exe` directly in the user's desktop session with full `autoElevate` + `uiAccess`.
    BeginNativeTaskmgrLaunch { max_window_ms: u32 },
    /// End an active temporary IFEO unhook lease early and immediately restore the snapshotted
    /// `Debugger` value.
    EndNativeTaskmgrLaunch { token: u64 },
    /// Terminate a process (or its entire descendant tree). Critical system processes are rejected.
    TerminateProcess { pid: u32, tree: bool },
    /// Suspend all threads of a process. Critical system processes are rejected.
    SuspendProcess { pid: u32 },
    /// Resume all threads of a process. Critical system processes are rejected.
    ResumeProcess { pid: u32 },
    /// Change the Win32 priority class of a process. Critical system processes are rejected.
    SetPriority { pid: u32, priority: ProcessPriority },
    /// Enable or disable Windows 11 Efficiency Mode (EcoQoS). Critical system processes are rejected.
    SetEcoQos { pid: u32, enabled: bool },
    /// Read elevated deep-inspection metadata (PEB + security token) for `pid`.
    InspectProcess { pid: u32 },
}

/// Elevated PEB + security token bundle returned by [`ServiceClient::inspect_process`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevatedProcessInspection {
    pub peb: Option<PebInfo>,
    pub token: Option<TokenInfo>,
    #[serde(default)]
    pub peb_error: Option<String>,
    #[serde(default)]
    pub token_error: Option<String>,
}

/// IPC response returned by `rustmgr-svc` to `rustmgr.exe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceResponse {
    /// Reply to [`ServiceRequest::Ping`].
    Pong { version: String, service_pid: u32 },
    /// Reply to [`ServiceRequest::GetIfeoStatus`].
    IfeoStatus(IfeoStatus),
    /// Generic success acknowledgement.
    Ok,
    /// Structured error returned by the service.
    Error { code: String, message: String },
    /// Reply to [`ServiceRequest::InspectProcess`] (boxed to keep enum size compact).
    ProcessInspection(Box<ElevatedProcessInspection>),
    /// Reply to [`ServiceRequest::BeginNativeTaskmgrLaunch`].
    NativeLaunchWindow {
        /// Opaque lease token passed back to [`ServiceRequest::EndNativeTaskmgrLaunch`].
        token: u64,
        /// Actual watchdog auto-restore duration granted by the service in milliseconds.
        #[serde(default)]
        expires_in_ms: u32,
    },
}

/// Converts a [`SysError`] into a structured [`ServiceResponse::Error`].
#[must_use]
pub fn error_response_from_sys_error(err: &SysError) -> ServiceResponse {
    let code = match err {
        SysError::AccessDenied { .. } => ERR_ACCESS_DENIED,
        SysError::NotFound { .. } => ERR_NOT_FOUND,
        SysError::InvalidInput(_) => ERR_INVALID_INPUT,
        SysError::Timeout { .. } => ERR_TIMEOUT,
        _ => ERR_INTERNAL,
    };
    ServiceResponse::Error {
        code: code.to_string(),
        message: err.to_string(),
    }
}

/// Maps a [`ServiceResponse::Error`] back into a typed [`SysError`].
#[must_use]
pub fn sys_error_from_response(code: &str, message: &str) -> SysError {
    match code {
        ERR_ACCESS_DENIED | ERR_PROTECTED_PROCESS => SysError::AccessDenied {
            context: message.to_string(),
        },
        ERR_NOT_FOUND => SysError::NotFound {
            context: message.to_string(),
        },
        ERR_INVALID_INPUT => SysError::InvalidInput(message.to_string()),
        ERR_TIMEOUT => SysError::Timeout {
            context: message.to_string(),
        },
        _ => SysError::Service {
            name: SERVICE_NAME.to_string(),
            code: 0,
            context: format!("{code}: {message}"),
        },
    }
}

/// Encodes `value` as a 4-byte little-endian length-prefixed UTF-8 JSON frame,
/// enforcing [`MAX_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(value)
        .map_err(|e| SysError::InvalidInput(format!("failed to serialize IPC frame: {e}")))?;
    if payload.is_empty() {
        return Err(SysError::InvalidInput(
            "serialized IPC frame payload is empty".to_string(),
        ));
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(SysError::InvalidInput(format!(
            "IPC frame size {} exceeds maximum allowed {} bytes",
            payload.len(),
            MAX_FRAME_BYTES
        )));
    }
    let len = payload.len() as u32;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Parses and validates a 4-byte little-endian frame length header against `1..=MAX_FRAME_BYTES`.
pub fn decode_frame_length(header: [u8; 4]) -> Result<usize> {
    let len = u32::from_le_bytes(header) as usize;
    if len == 0 {
        return Err(SysError::InvalidInput(
            "received empty 0-byte IPC frame".to_string(),
        ));
    }
    if len > MAX_FRAME_BYTES {
        return Err(SysError::InvalidInput(format!(
            "IPC frame length {len} exceeds maximum allowed {MAX_FRAME_BYTES} bytes"
        )));
    }
    Ok(len)
}

/// Deserializes a UTF-8 JSON frame payload after enforcing [`MAX_FRAME_BYTES`].
pub fn decode_frame_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T> {
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(SysError::InvalidInput(format!(
            "invalid IPC frame payload length {} (expected 1..={MAX_FRAME_BYTES})",
            payload.len()
        )));
    }
    serde_json::from_slice(payload)
        .map_err(|e| SysError::InvalidInput(format!("failed to deserialize IPC frame: {e}")))
}

/// Writes a single 4-byte little-endian length-prefixed UTF-8 JSON frame to `writer`.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<()> {
    let frame = encode_frame(value)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Reads a single 4-byte little-endian length-prefixed UTF-8 JSON frame from `reader`,
/// validating [`MAX_FRAME_BYTES`] before allocating the payload buffer.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let len = decode_frame_length(header)?;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    decode_frame_payload(&payload)
}

/// Bounded Named Pipe client for communicating with `rustmgr-svc`.
#[derive(Debug, Clone)]
pub struct ServiceClient {
    pipe_name: String,
    connect_timeout: Duration,
    io_timeout: Duration,
}

impl Default for ServiceClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceClient {
    /// Creates a client targeting [`SERVICE_PIPE_NAME`] with default bounded timeouts
    /// (400ms connect, 3s I/O).
    #[must_use]
    pub fn new() -> Self {
        Self {
            pipe_name: SERVICE_PIPE_NAME.to_string(),
            connect_timeout: DEFAULT_PIPE_TIMEOUT,
            io_timeout: DEFAULT_IO_TIMEOUT,
        }
    }

    /// Creates a client targeting a custom Named Pipe path (useful for integration tests).
    #[must_use]
    pub fn with_pipe_name(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            connect_timeout: DEFAULT_PIPE_TIMEOUT,
            io_timeout: DEFAULT_IO_TIMEOUT,
        }
    }

    /// Creates a client targeting a custom Named Pipe path with explicit connect and I/O timeouts.
    #[must_use]
    pub fn with_pipe_and_timeouts(
        pipe_name: impl Into<String>,
        connect_timeout: Duration,
        io_timeout: Duration,
    ) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            connect_timeout,
            io_timeout,
        }
    }

    /// Creates a client using `timeout` for both connect and request/response I/O.
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            pipe_name: SERVICE_PIPE_NAME.to_string(),
            connect_timeout: timeout,
            io_timeout: timeout,
        }
    }

    /// Creates a client with explicit connect and I/O timeouts.
    #[must_use]
    pub fn with_timeouts(connect_timeout: Duration, io_timeout: Duration) -> Self {
        Self {
            pipe_name: SERVICE_PIPE_NAME.to_string(),
            connect_timeout,
            io_timeout,
        }
    }

    /// Sends one [`ServiceRequest`] and waits (within `io_timeout`) for a [`ServiceResponse`].
    pub fn send(&self, request: &ServiceRequest) -> Result<ServiceResponse> {
        let frame = encode_frame(request)?;
        let pipe = self.connect()?;
        let io_event = create_manual_reset_event()?;
        let deadline = Instant::now() + self.io_timeout;

        overlapped_write_all(&pipe, &io_event, &frame, deadline)?;

        let mut header = [0u8; 4];
        overlapped_read_exact(&pipe, &io_event, &mut header, deadline)?;
        let payload_len = decode_frame_length(header)?;

        let mut payload = vec![0u8; payload_len];
        overlapped_read_exact(&pipe, &io_event, &mut payload, deadline)?;
        decode_frame_payload(&payload)
    }

    /// Performs a `Ping` handshake and returns `(service_version, service_pid)`.
    pub fn ping(&self) -> Result<(String, u32)> {
        match self.send(&ServiceRequest::Ping)? {
            ServiceResponse::Pong {
                version,
                service_pid,
            } => Ok((version, service_pid)),
            ServiceResponse::Error { code, message } => {
                Err(sys_error_from_response(&code, &message))
            }
            other => Err(unexpected_response("Ping", &other)),
        }
    }

    /// Returns `true` if `rustmgr-svc` responds to [`ServiceRequest::Ping`] within the client timeout.
    #[must_use]
    pub fn is_service_reachable(&self) -> bool {
        self.ping().is_ok()
    }

    /// Queries IFEO status through the helper service.
    pub fn query_ifeo_status(&self) -> Result<IfeoStatus> {
        match self.send(&ServiceRequest::GetIfeoStatus)? {
            ServiceResponse::IfeoStatus(status) => Ok(status),
            ServiceResponse::Error { code, message } => {
                Err(sys_error_from_response(&code, &message))
            }
            other => Err(unexpected_response("GetIfeoStatus", &other)),
        }
    }

    /// Requests the helper service to enable IFEO for its verified sibling `rustmgr.exe`.
    pub fn enable_ifeo(&self) -> Result<()> {
        expect_ok("EnableIfeo", self.send(&ServiceRequest::EnableIfeo)?)
    }

    /// Requests the helper service to disable IFEO (`force == false` only removes self).
    pub fn disable_ifeo(&self, force: bool) -> Result<()> {
        expect_ok(
            "DisableIfeo",
            self.send(&ServiceRequest::DisableIfeo { force })?,
        )
    }

    /// Opens a bounded temporary IFEO unhook window on the helper service and returns
    /// `(lease_token, granted_expires_in_ms)`.
    pub fn begin_native_taskmgr_launch(&self, max_window_ms: u32) -> Result<(u64, u32)> {
        let clamped = max_window_ms.clamp(250, MAX_NATIVE_TASKMGR_WINDOW_MS);
        match self.send(&ServiceRequest::BeginNativeTaskmgrLaunch {
            max_window_ms: clamped,
        })? {
            ServiceResponse::NativeLaunchWindow {
                token,
                expires_in_ms,
            } => Ok((token, expires_in_ms)),
            ServiceResponse::Error { code, message } => {
                Err(sys_error_from_response(&code, &message))
            }
            other => Err(unexpected_response("BeginNativeTaskmgrLaunch", &other)),
        }
    }

    /// Closes an active temporary IFEO unhook lease early so the service restores `Debugger` immediately.
    pub fn end_native_taskmgr_launch(&self, token: u64) -> Result<()> {
        expect_ok(
            "EndNativeTaskmgrLaunch",
            self.send(&ServiceRequest::EndNativeTaskmgrLaunch { token })?,
        )
    }

    /// Requests the helper service to terminate `pid` (or its entire process tree).
    pub fn terminate_process(&self, pid: u32, tree: bool) -> Result<()> {
        expect_ok(
            "TerminateProcess",
            self.send(&ServiceRequest::TerminateProcess { pid, tree })?,
        )
    }

    /// Requests the helper service to suspend `pid`.
    pub fn suspend_process(&self, pid: u32) -> Result<()> {
        expect_ok(
            "SuspendProcess",
            self.send(&ServiceRequest::SuspendProcess { pid })?,
        )
    }

    /// Requests the helper service to resume `pid`.
    pub fn resume_process(&self, pid: u32) -> Result<()> {
        expect_ok(
            "ResumeProcess",
            self.send(&ServiceRequest::ResumeProcess { pid })?,
        )
    }

    /// Requests the helper service to change the Win32 priority class of `pid`.
    pub fn set_priority(&self, pid: u32, priority: ProcessPriority) -> Result<()> {
        expect_ok(
            "SetPriority",
            self.send(&ServiceRequest::SetPriority { pid, priority })?,
        )
    }

    /// Requests the helper service to enable or disable Efficiency Mode (EcoQoS) on `pid`.
    pub fn set_eco_qos(&self, pid: u32, enabled: bool) -> Result<()> {
        expect_ok(
            "SetEcoQos",
            self.send(&ServiceRequest::SetEcoQos { pid, enabled })?,
        )
    }

    /// Requests elevated PEB + security token inspection of `pid` from the helper service.
    pub fn inspect_process(&self, pid: u32) -> Result<ElevatedProcessInspection> {
        match self.send(&ServiceRequest::InspectProcess { pid })? {
            ServiceResponse::ProcessInspection(info) => Ok(*info),
            ServiceResponse::Error { code, message } => {
                Err(sys_error_from_response(&code, &message))
            }
            other => Err(unexpected_response("InspectProcess", &other)),
        }
    }

    fn connect(&self) -> Result<OwnedHandle> {
        if self.pipe_name.is_empty() {
            return Err(SysError::InvalidInput(
                "service pipe name must be non-empty".to_string(),
            ));
        }

        let wide_pipe = to_wide_null(&self.pipe_name);
        let deadline = Instant::now() + self.connect_timeout;

        loop {
            // SAFETY: `wide_pipe` is NUL-terminated UTF-16. `FILE_FLAG_OVERLAPPED` guarantees
            // subsequent reads and writes can be cancelled deterministically on timeout.
            let raw = unsafe {
                CreateFileW(
                    wide_pipe.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                )
            };
            if !raw.is_null() && raw != INVALID_HANDLE_VALUE {
                return OwnedHandle::new(raw)
                    .ok_or_else(|| SysError::last_win32("CreateFileW(service pipe)"));
            }

            // SAFETY: Reads immediate thread-local error after `CreateFileW`.
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Err(SysError::Timeout {
                        context: format!("waiting for busy pipe '{}'", self.pipe_name),
                    });
                };
                let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
                // SAFETY: `wide_pipe` is NUL-terminated UTF-16.
                let available = unsafe { WaitNamedPipeW(wide_pipe.as_ptr(), wait_ms) };
                if available == 0 {
                    // SAFETY: Reads immediate thread-local error after `WaitNamedPipeW`.
                    let wait_err = unsafe { GetLastError() };
                    if wait_err == ERROR_FILE_NOT_FOUND || wait_err == ERROR_ACCESS_DENIED {
                        return Err(SysError::from_win32(
                            wait_err,
                            format!("WaitNamedPipeW('{}')", self.pipe_name),
                        ));
                    }
                    if Instant::now() >= deadline {
                        return Err(SysError::Timeout {
                            context: format!("WaitNamedPipeW('{}')", self.pipe_name),
                        });
                    }
                }
                continue;
            }

            // Fail fast on `ERROR_FILE_NOT_FOUND` (service not running) or `ERROR_ACCESS_DENIED`
            // so callers never burn the timeout when the optional helper service is absent.
            return Err(SysError::from_win32(
                err,
                format!("CreateFileW('{}')", self.pipe_name),
            ));
        }
    }
}

/// Convenience probe returning `true` when the optional `rustmgr-svc` helper service is
/// running and reachable over [`SERVICE_PIPE_NAME`].
#[must_use]
pub fn is_service_reachable() -> bool {
    ServiceClient::with_timeout(DEFAULT_PIPE_TIMEOUT).is_service_reachable()
}

fn expect_ok(op: &str, response: ServiceResponse) -> Result<()> {
    match response {
        ServiceResponse::Ok => Ok(()),
        ServiceResponse::Error { code, message } => Err(sys_error_from_response(&code, &message)),
        other => Err(unexpected_response(op, &other)),
    }
}

fn unexpected_response(op: &str, response: &ServiceResponse) -> SysError {
    SysError::Service {
        name: SERVICE_NAME.to_string(),
        code: 0,
        context: format!("unexpected response to {op}: {response:?}"),
    }
}

fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled manual-reset Win32 Event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW(service_ipc)"))
}

fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is an owned valid handle; `ov` lives on the caller's stack until
    // `GetOverlappedResult(..., bWait = 1)` confirms kernel completion or cancellation.
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

fn overlapped_write_all(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    mut buf: &[u8],
    deadline: Instant,
) -> Result<()> {
    while !buf.is_empty() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(SysError::Timeout {
                context: "WriteFile(service pipe)".to_string(),
            });
        };

        // SAFETY: `io_event` is a valid owned manual-reset Win32 Event.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initialization is valid for `OVERLAPPED`.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();

        let chunk_len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` and `ov` stay pinned until synchronous completion or `GetOverlappedResult`.
        // Overlapped `WriteFile` passes `lpNumberOfBytesWritten = NULL` per Win32 documentation.
        let ok = unsafe { WriteFile(pipe.raw(), buf.as_ptr(), chunk_len, null_mut(), &mut ov) };

        let mut written = 0u32;
        if ok != 0 {
            // SAFETY: Synchronous completion on overlapped handle; read actual count.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut written, 0) } == 0 {
                return Err(SysError::last_win32("GetOverlappedResult(WriteFile sync)"));
            }
        } else {
            // SAFETY: Immediate error after `WriteFile`.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(SysError::from_win32(err, "WriteFile(service pipe)"));
            }
            let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
            // SAFETY: `io_event` is a valid Win32 event handle.
            let wait = unsafe { WaitForSingleObject(io_event.raw(), wait_ms) };
            if wait != WAIT_OBJECT_0 {
                cancel_and_drain_overlapped(pipe, &ov);
                return Err(SysError::Timeout {
                    context: "WriteFile(service pipe) wait".to_string(),
                });
            }
            // SAFETY: `io_event` was signaled so overlapped write completed.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut written, 0) } == 0 {
                return Err(SysError::last_win32("GetOverlappedResult(WriteFile)"));
            }
        }

        if written == 0 {
            return Err(SysError::Io(std::io::Error::new(
                ErrorKind::WriteZero,
                "service pipe wrote 0 bytes",
            )));
        }
        buf = &buf[(written as usize).min(buf.len())..];
    }
    Ok(())
}

fn overlapped_read_exact(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    mut buf: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    while !buf.is_empty() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(SysError::Timeout {
                context: "ReadFile(service pipe)".to_string(),
            });
        };

        // SAFETY: `io_event` is a valid owned manual-reset Win32 Event.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initialization is valid for `OVERLAPPED`.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();

        let chunk_len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` and `ov` stay alive until synchronous completion or `GetOverlappedResult`.
        let ok = unsafe { ReadFile(pipe.raw(), buf.as_mut_ptr(), chunk_len, null_mut(), &mut ov) };

        let mut read = 0u32;
        if ok != 0 {
            // SAFETY: Synchronous overlapped completion; read actual byte count.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut read, 0) } == 0 {
                return Err(SysError::last_win32("GetOverlappedResult(ReadFile sync)"));
            }
        } else {
            // SAFETY: Immediate error after `ReadFile`.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(SysError::from_win32(err, "ReadFile(service pipe)"));
            }
            let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
            // SAFETY: `io_event` is a valid Win32 event handle.
            let wait = unsafe { WaitForSingleObject(io_event.raw(), wait_ms) };
            if wait != WAIT_OBJECT_0 {
                cancel_and_drain_overlapped(pipe, &ov);
                return Err(SysError::Timeout {
                    context: "ReadFile(service pipe) wait".to_string(),
                });
            }
            // SAFETY: `io_event` was signaled so overlapped read completed.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut read, 0) } == 0 {
                return Err(SysError::last_win32("GetOverlappedResult(ReadFile)"));
            }
        }

        if read == 0 {
            return Err(SysError::Io(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "service pipe closed before full frame arrived",
            )));
        }
        let advance = (read as usize).min(buf.len());
        buf = &mut buf[advance..];
    }
    Ok(())
}

// ============================================================================
// Windows Service Control Manager (SCM) Lifecycle Manager for `rustmgr-svc`
// ============================================================================

/// Runtime installation and execution state of the optional `rustmgr-svc` helper service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServiceState {
    /// Service is not registered in the Windows Service Control Manager.
    NotInstalled,
    /// Service is installed and currently stopped.
    Stopped,
    /// Service is transitioning to `Running`.
    StartPending,
    /// Service is transitioning to `Stopped`.
    StopPending,
    /// Service is actively running.
    Running,
    /// Unrecognized or paused SCM state code.
    Unknown(u32),
}

impl ServiceState {
    /// Maps a raw Win32 `SERVICE_STATUS_PROCESS::dwCurrentState` value to [`ServiceState`].
    #[must_use]
    pub const fn from_win32(raw: u32) -> Self {
        match raw {
            SERVICE_STOPPED => Self::Stopped,
            SERVICE_START_PENDING => Self::StartPending,
            SERVICE_STOP_PENDING => Self::StopPending,
            SERVICE_RUNNING => Self::Running,
            other => Self::Unknown(other),
        }
    }

    /// Returns `true` if the service is registered in SCM.
    #[must_use]
    pub const fn is_installed(self) -> bool {
        !matches!(self, Self::NotInstalled)
    }

    /// Returns `true` if the service is currently in [`ServiceState::Running`].
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Combined SCM status and sibling binary discovery snapshot for `rustmgr-svc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceInfo {
    /// Current SCM state (readable by non-elevated users via `SERVICE_QUERY_STATUS`).
    pub state: ServiceState,
    /// `true` if the sibling `rustmgr-svc.exe` binary exists on disk next to `rustmgr.exe`.
    pub binary_present: bool,
    /// Expected normalized path to the sibling `rustmgr-svc.exe` binary, if resolvable.
    pub binary_path: Option<PathBuf>,
}

/// Computes the sibling `rustmgr-svc.exe` path residing in the same directory as `current_exe`.
///
/// Strips any Win32 verbatim `\\?\` prefix so the resulting path is safe for SCM registration
/// and display. Returns `None` if `current_exe` has no non-empty parent directory.
#[must_use]
pub fn helper_service_exe_path(current_exe: &Path) -> Option<PathBuf> {
    let normalized = normalize_shell_exe_path(current_exe);
    let parent = normalized.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    Some(parent.join(SERVICE_BINARY_NAME))
}

/// Queries the current SCM state of [`SERVICE_NAME`].
///
/// Uses `SC_MANAGER_CONNECT` and `SERVICE_QUERY_STATUS` so non-elevated standard users can
/// query service status without requiring Administrator privileges.
pub fn query_service_state() -> Result<ServiceState> {
    // SAFETY: Standard read-only SCM connection handle.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(SC_MANAGER_CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens `rustmgr-svc` with minimal `SERVICE_QUERY_STATUS` rights.
    let raw_svc = unsafe { OpenServiceW(scm.raw(), wide_name.as_ptr(), SERVICE_QUERY_STATUS) };
    let Some(svc) = OwnedScHandle::new(raw_svc) else {
        // SAFETY: Reads immediate error after `OpenServiceW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(ServiceState::NotInstalled);
        }
        return Err(SysError::from_win32(
            err,
            format!("OpenServiceW('{SERVICE_NAME}', QUERY_STATUS)"),
        ));
    };

    let ssp = query_service_status_process(&svc)?;
    Ok(ServiceState::from_win32(ssp.dwCurrentState))
}

/// Queries both the SCM status of `rustmgr-svc` and whether the sibling `rustmgr-svc.exe`
/// binary exists alongside `current_exe`.
///
/// Never requires elevation and never panics.
#[must_use]
pub fn query_service_info(current_exe: &Path) -> ServiceInfo {
    let binary_path = helper_service_exe_path(current_exe);
    let binary_present = binary_path.as_deref().is_some_and(Path::is_file);
    let state = match query_service_state() {
        Ok(state) => state,
        Err(err) => {
            warn!(error = %err, "failed to query rustmgr-svc SCM state");
            ServiceState::Unknown(0)
        }
    };
    ServiceInfo {
        state,
        binary_present,
        binary_path,
    }
}

/// Installs (or updates the configuration of) `rustmgr-svc` pointing to `service_exe`,
/// sets its description, starts it, and waits up to 8 seconds for `SERVICE_RUNNING`.
///
/// Requires Administrator privileges.
pub fn install_and_start_service(service_exe: &Path) -> Result<()> {
    let canonical = validate_service_executable(service_exe)?;
    let bin_path_cmd = format!("\"{}\"", canonical.display());
    let wide_name = to_wide_null(SERVICE_NAME);
    let wide_display = to_wide_null(SERVICE_DISPLAY_NAME);
    let wide_bin = to_wide_null(&bin_path_cmd);

    // SAFETY: Opens SCM for service creation/configuration (requires elevation).
    let raw_scm = unsafe {
        OpenSCManagerW(
            null(),
            null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        )
    };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CREATE_SERVICE)"))?;

    // SAFETY: All string pointers are valid NUL-terminated UTF-16 slices. Passing NULL for
    // `lpServiceStartName` installs under `NT AUTHORITY\LocalSystem`.
    let raw_svc = unsafe {
        CreateServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            wide_display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            wide_bin.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
        )
    };

    let svc = if let Some(handle) = OwnedScHandle::new(raw_svc) {
        handle
    } else {
        // SAFETY: Reads immediate Win32 error after `CreateServiceW`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_EXISTS {
            return Err(SysError::from_win32(
                err,
                format!("CreateServiceW('{SERVICE_NAME}')"),
            ));
        }

        // Service already exists: open it, update binary path + auto-start config, and ensure started.
        // SAFETY: Opens existing service for config update, start, and status polling.
        let existing_raw = unsafe {
            OpenServiceW(
                scm.raw(),
                wide_name.as_ptr(),
                SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_QUERY_STATUS,
            )
        };
        let existing = OwnedScHandle::new(existing_raw).ok_or_else(|| {
            SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', CHANGE_CONFIG)"))
        })?;

        // SAFETY: Valid owned service handle and NUL-terminated UTF-16 binary/display strings.
        let changed = unsafe {
            ChangeServiceConfigW(
                existing.raw(),
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                wide_bin.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                wide_display.as_ptr(),
            )
        };
        if changed == 0 {
            return Err(SysError::last_win32(format!(
                "ChangeServiceConfigW('{SERVICE_NAME}')"
            )));
        }
        existing
    };

    set_service_description(&svc, SERVICE_DESCRIPTION);
    start_and_wait_running(&svc)
}

/// Starts the installed `rustmgr-svc` helper service and waits up to 8 seconds for it to reach
/// `SERVICE_RUNNING`. Succeeds idempotently if already running.
///
/// Requires Administrator privileges.
pub fn start_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service with start + status query access.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_START | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedScHandle::new(raw_svc)
        .ok_or_else(|| SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', START)")))?;

    start_and_wait_running(&svc)
}

/// Gracefully stops the `rustmgr-svc` helper service and waits up to 5 seconds for
/// `SERVICE_STOPPED`. Succeeds idempotently if already stopped.
///
/// Requires Administrator privileges.
pub fn stop_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service with stop + status query access.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedScHandle::new(raw_svc)
        .ok_or_else(|| SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', STOP)")))?;

    stop_and_wait_stopped(&svc)
}

/// Stops `rustmgr-svc` gracefully (waiting up to 5 seconds) and deletes its SCM registration.
///
/// Succeeds idempotently if the service is already uninstalled or marked for deletion.
/// Requires Administrator privileges.
pub fn uninstall_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service for stop, status query, and deletion.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE,
        )
    };
    let Some(svc) = OwnedScHandle::new(raw_svc) else {
        // SAFETY: Reads immediate error after `OpenServiceW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(SysError::from_win32(
            err,
            format!("OpenServiceW('{SERVICE_NAME}', DELETE)"),
        ));
    };

    // Best-effort graceful stop before deleting so SCM removes the service immediately instead
    // of deferring until reboot.
    if let Err(err) = stop_and_wait_stopped(&svc) {
        warn!(error = %err, "graceful stop before uninstall did not complete cleanly; proceeding with DeleteService");
    }

    // SAFETY: `svc` is an owned valid handle opened with `DELETE`.
    if unsafe { DeleteService(svc.raw()) } == 0 {
        // SAFETY: Reads immediate error after `DeleteService`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_MARKED_FOR_DELETE {
            return Err(SysError::from_win32(
                err,
                format!("DeleteService('{SERVICE_NAME}')"),
            ));
        }
    }
    Ok(())
}

fn validate_service_executable(service_exe: &Path) -> Result<PathBuf> {
    if !service_exe.is_file() {
        return Err(SysError::NotFound {
            context: format!("helper service binary '{}'", service_exe.display()),
        });
    }
    let is_exe = service_exe
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(SysError::InvalidInput(format!(
            "helper service path '{}' must be an .exe binary",
            service_exe.display()
        )));
    }
    let canonical = std::fs::canonicalize(service_exe)?;
    let normalized = normalize_shell_exe_path(&canonical);
    let lossy = normalized.to_string_lossy();
    if lossy.contains('"') || lossy.contains('\0') {
        return Err(SysError::InvalidInput(format!(
            "helper service path '{}' contains disallowed characters",
            normalized.display()
        )));
    }
    Ok(normalized)
}

fn set_service_description(svc: &OwnedScHandle, description: &str) {
    let mut wide_desc = to_wide_null(description);
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: wide_desc.as_mut_ptr(),
    };
    // SAFETY: `desc` points to `wide_desc`, valid NUL-terminated UTF-16 for the duration of the call.
    let ok = unsafe {
        ChangeServiceConfig2W(
            svc.raw(),
            SERVICE_CONFIG_DESCRIPTION,
            (&desc as *const SERVICE_DESCRIPTIONW).cast::<c_void>(),
        )
    };
    if ok == 0 {
        warn!(
            code = unsafe { GetLastError() },
            "ChangeServiceConfig2W(SERVICE_CONFIG_DESCRIPTION) failed"
        );
    }
}

fn query_service_status_process(svc: &OwnedScHandle) -> Result<SERVICE_STATUS_PROCESS> {
    // SAFETY: Zero-initialization is valid for `SERVICE_STATUS_PROCESS`.
    let mut ssp: SERVICE_STATUS_PROCESS = unsafe { zeroed() };
    let mut needed = 0u32;
    // SAFETY: `ssp` has exact size `size_of::<SERVICE_STATUS_PROCESS>()`.
    let ok = unsafe {
        QueryServiceStatusEx(
            svc.raw(),
            SC_STATUS_PROCESS_INFO,
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "QueryServiceStatusEx('{SERVICE_NAME}')"
        )));
    }
    Ok(ssp)
}

fn start_and_wait_running(svc: &OwnedScHandle) -> Result<()> {
    // SAFETY: Valid owned service handle with `SERVICE_START`.
    if unsafe { StartServiceW(svc.raw(), 0, null()) } == 0 {
        // SAFETY: Reads immediate error after `StartServiceW`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(SysError::from_win32(
                err,
                format!("StartServiceW('{SERVICE_NAME}')"),
            ));
        }
    }

    let deadline = Instant::now() + SERVICE_START_WAIT_TIMEOUT;
    loop {
        let ssp = query_service_status_process(svc)?;
        match ssp.dwCurrentState {
            SERVICE_RUNNING => return Ok(()),
            SERVICE_STOPPED => {
                return Err(SysError::Service {
                    name: SERVICE_NAME.to_string(),
                    code: ssp.dwWin32ExitCode,
                    context: format!(
                        "service exited during startup (win32_exit={}, service_exit={})",
                        ssp.dwWin32ExitCode, ssp.dwServiceSpecificExitCode
                    ),
                });
            }
            _ => {
                if Instant::now() >= deadline {
                    return Err(SysError::Timeout {
                        context: format!(
                            "waiting for '{SERVICE_NAME}' to reach SERVICE_RUNNING (last state={})",
                            ssp.dwCurrentState
                        ),
                    });
                }
                std::thread::sleep(SERVICE_POLL_INTERVAL);
            }
        }
    }
}

fn stop_and_wait_stopped(svc: &OwnedScHandle) -> Result<()> {
    // SAFETY: Zero-initialization is valid for `SERVICE_STATUS`.
    let mut status: SERVICE_STATUS = unsafe { zeroed() };
    // SAFETY: Valid owned service handle with `SERVICE_STOP`.
    if unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } == 0 {
        // SAFETY: Reads immediate error after `ControlService`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_NOT_ACTIVE {
            return Ok(());
        }
        return Err(SysError::from_win32(
            err,
            format!("ControlService(STOP, '{SERVICE_NAME}')"),
        ));
    }

    let deadline = Instant::now() + SERVICE_STOP_WAIT_TIMEOUT;
    loop {
        let ssp = query_service_status_process(svc)?;
        if ssp.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(SysError::Timeout {
                context: format!(
                    "waiting for '{SERVICE_NAME}' to reach SERVICE_STOPPED (last state={})",
                    ssp.dwCurrentState
                ),
            });
        }
        std::thread::sleep(SERVICE_POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspector::{ElevationType, IntegrityLevel, TokenPrivilege};
    use std::io::Cursor;

    #[test]
    fn frame_roundtrips_all_service_request_variants() {
        let requests = vec![
            ServiceRequest::Ping,
            ServiceRequest::GetIfeoStatus,
            ServiceRequest::EnableIfeo,
            ServiceRequest::DisableIfeo { force: false },
            ServiceRequest::DisableIfeo { force: true },
            ServiceRequest::BeginNativeTaskmgrLaunch {
                max_window_ms: 3_000,
            },
            ServiceRequest::EndNativeTaskmgrLaunch { token: 42 },
            ServiceRequest::TerminateProcess {
                pid: 1234,
                tree: false,
            },
            ServiceRequest::TerminateProcess {
                pid: 5678,
                tree: true,
            },
            ServiceRequest::SuspendProcess { pid: 1000 },
            ServiceRequest::ResumeProcess { pid: 1000 },
            ServiceRequest::SetPriority {
                pid: 2048,
                priority: ProcessPriority::High,
            },
            ServiceRequest::SetEcoQos {
                pid: 2048,
                enabled: true,
            },
            ServiceRequest::InspectProcess { pid: 4096 },
        ];

        for req in requests {
            let mut wire = Vec::new();
            write_frame(&mut wire, &req).expect("write_frame must succeed");
            let mut cursor = Cursor::new(wire);
            let decoded: ServiceRequest =
                read_frame(&mut cursor).expect("read_frame must decode request");
            assert_eq!(decoded, req);
        }
    }

    #[test]
    fn frame_roundtrips_all_service_response_variants() {
        let peb = PebInfo {
            is_wow64: false,
            command_line: Some(r#""C:\Program Files\App\app.exe" --flag"#.to_string()),
            current_directory: Some(r"C:\Program Files\App".to_string()),
            image_path: Some(r"C:\Program Files\App\app.exe".to_string()),
            environment: vec![("PATH".to_string(), r"C:\Windows".to_string())],
        };
        let token = TokenInfo {
            user_name: Some(r"NT AUTHORITY\SYSTEM".to_string()),
            user_sid: Some("S-1-5-18".to_string()),
            integrity_level: IntegrityLevel::System,
            integrity_rid: Some(0x4000),
            is_elevated: true,
            elevation_type: ElevationType::Default,
            is_app_container: false,
            app_container_sid: None,
            session_id: Some(0),
            privileges: vec![TokenPrivilege {
                name: "SeDebugPrivilege".to_string(),
                enabled: true,
                enabled_by_default: true,
                removed: false,
            }],
        };

        let responses = vec![
            ServiceResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                service_pid: 4242,
            },
            ServiceResponse::IfeoStatus(IfeoStatus::Disabled),
            ServiceResponse::IfeoStatus(IfeoStatus::EnabledSelf {
                debugger: r#""C:\rustmgr\rustmgr.exe" --ifeo-launched"#.to_string(),
            }),
            ServiceResponse::IfeoStatus(IfeoStatus::EnabledOther {
                debugger: r"C:\Tools\procexp64.exe".to_string(),
            }),
            ServiceResponse::IfeoStatus(IfeoStatus::Error("access denied".to_string())),
            ServiceResponse::Ok,
            ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: "cannot terminate lsass.exe".to_string(),
            },
            ServiceResponse::ProcessInspection(Box::new(ElevatedProcessInspection {
                peb: Some(peb),
                token: Some(token),
                peb_error: None,
                token_error: None,
            })),
            ServiceResponse::NativeLaunchWindow {
                token: 99,
                expires_in_ms: 5_000,
            },
        ];

        for resp in responses {
            let mut wire = Vec::new();
            write_frame(&mut wire, &resp).expect("write_frame must succeed");
            let mut cursor = Cursor::new(wire);
            let decoded: ServiceResponse =
                read_frame(&mut cursor).expect("read_frame must decode response");
            assert_eq!(decoded, resp);
        }
    }

    #[test]
    fn rejects_empty_and_oversized_frames_before_allocating() {
        // 0-byte header must be rejected.
        let zero_hdr = 0u32.to_le_bytes();
        assert!(decode_frame_length(zero_hdr).is_err());
        let mut cursor = Cursor::new(zero_hdr.to_vec());
        assert!(read_frame::<_, ServiceRequest>(&mut cursor).is_err());

        // MAX_FRAME_BYTES + 1 header must be rejected without attempting allocation.
        let too_big_len = (MAX_FRAME_BYTES as u32) + 1;
        let big_hdr = too_big_len.to_le_bytes();
        assert!(decode_frame_length(big_hdr).is_err());
        let mut cursor = Cursor::new(big_hdr.to_vec());
        assert!(read_frame::<_, ServiceRequest>(&mut cursor).is_err());

        // Extreme u32::MAX header must be rejected immediately.
        let huge_hdr = u32::MAX.to_le_bytes();
        assert!(decode_frame_length(huge_hdr).is_err());

        // Oversized serialize payload must be rejected by `encode_frame` / `write_frame`.
        let oversized = ServiceResponse::Error {
            code: ERR_INTERNAL.to_string(),
            message: "x".repeat(MAX_FRAME_BYTES + 16),
        };
        assert!(encode_frame(&oversized).is_err());
        let mut sink = Vec::new();
        assert!(write_frame(&mut sink, &oversized).is_err());
        assert!(sink.is_empty());
    }

    #[test]
    fn computes_sibling_helper_service_exe_path_cleanly() {
        assert_eq!(
            helper_service_exe_path(Path::new(r"C:\Program Files\rustmgr\rustmgr.exe")),
            Some(PathBuf::from(r"C:\Program Files\rustmgr\rustmgr-svc.exe"))
        );
        assert_eq!(
            helper_service_exe_path(Path::new(r"\\?\C:\Tools\Папка\rustmgr.exe")),
            Some(PathBuf::from(r"C:\Tools\Папка\rustmgr-svc.exe"))
        );
        assert_eq!(
            helper_service_exe_path(Path::new(r"\\?\UNC\server\share\rustmgr.exe")),
            Some(PathBuf::from(r"\\server\share\rustmgr-svc.exe"))
        );
        assert_eq!(helper_service_exe_path(Path::new("rustmgr.exe")), None);
        assert_eq!(helper_service_exe_path(Path::new("")), None);
    }

    #[test]
    fn maps_service_error_codes_roundtrip() {
        let resp = error_response_from_sys_error(&SysError::AccessDenied {
            context: "OpenProcess".to_string(),
        });
        assert!(matches!(
            resp,
            ServiceResponse::Error { ref code, .. } if code == ERR_ACCESS_DENIED
        ));
        assert!(sys_error_from_response(ERR_ACCESS_DENIED, "denied").is_access_denied());
        assert!(sys_error_from_response(ERR_PROTECTED_PROCESS, "lsass").is_access_denied());
        assert!(sys_error_from_response(ERR_NOT_FOUND, "missing").is_not_found());
        assert!(matches!(
            sys_error_from_response(ERR_TIMEOUT, "slow"),
            SysError::Timeout { .. }
        ));
    }

    #[test]
    fn live_readonly_query_service_info_and_nonexistent_pipe_fail_fast() {
        let current_exe = std::env::current_exe().expect("current_exe");
        let info = query_service_info(&current_exe);
        assert!(info.binary_path.is_some());
        // Should cleanly return NotInstalled / Stopped / Running without panicking or mutating SCM.
        let _ = info.state;

        // Connecting to a non-existent pipe must fail immediately (well under timeout).
        let bogus_pipe = format!(r"\\.\pipe\rustmgr_nonexistent_test_{}", std::process::id());
        let client = ServiceClient::with_pipe_name(bogus_pipe);
        let started = Instant::now();
        let err = client.ping().expect_err("non-existent pipe must error");
        assert!(err.is_not_found(), "expected NotFound, got {err:?}");
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "non-existent pipe should fail fast, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn overlapped_pipe_client_roundtrips_and_enforces_timeout() {
        use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
        };
        use windows_sys::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        };

        // 1. Live Ping roundtrip over a real byte-mode Named Pipe.
        let pipe_name = format!(r"\\.\pipe\rustmgr_svc_rt_test_{}", std::process::id());
        let wide_pipe = to_wide_null(&pipe_name);
        // SAFETY: Valid NUL-terminated pipe path for local test instance.
        let raw_server = unsafe {
            CreateNamedPipeW(
                wide_pipe.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65_536,
                65_536,
                0,
                null(),
            )
        };
        let server_pipe = OwnedHandle::new(raw_server).expect("test named pipe must create");

        let server_thread = std::thread::spawn(move || {
            // SAFETY: Valid owned server pipe handle.
            let connected = unsafe { ConnectNamedPipe(server_pipe.raw(), null_mut()) };
            if connected == 0 {
                let err = unsafe { GetLastError() };
                assert_eq!(
                    err, ERROR_PIPE_CONNECTED,
                    "unexpected ConnectNamedPipe error {err}"
                );
            }

            let mut hdr = [0u8; 4];
            let mut got = 0u32;
            // SAFETY: Synchronous server read of 4-byte length prefix.
            assert_ne!(
                unsafe { ReadFile(server_pipe.raw(), hdr.as_mut_ptr(), 4, &mut got, null_mut()) },
                0
            );
            assert_eq!(got, 4);
            let len = decode_frame_length(hdr).expect("valid request header");
            let mut body = vec![0u8; len];
            // SAFETY: Synchronous server read of JSON payload.
            assert_ne!(
                unsafe {
                    ReadFile(
                        server_pipe.raw(),
                        body.as_mut_ptr(),
                        len as u32,
                        &mut got,
                        null_mut(),
                    )
                },
                0
            );
            let req: ServiceRequest = decode_frame_payload(&body[..got as usize]).expect("decode");
            assert_eq!(req, ServiceRequest::Ping);

            let resp = ServiceResponse::Pong {
                version: "test-1.0".to_string(),
                service_pid: 7777,
            };
            let wire = encode_frame(&resp).expect("encode response");
            let mut written = 0u32;
            // SAFETY: Synchronous server write of framed response.
            assert_ne!(
                unsafe {
                    WriteFile(
                        server_pipe.raw(),
                        wire.as_ptr(),
                        wire.len() as u32,
                        &mut written,
                        null_mut(),
                    )
                },
                0
            );
            assert_eq!(written as usize, wire.len());
            unsafe {
                FlushFileBuffers(server_pipe.raw());
                DisconnectNamedPipe(server_pipe.raw());
            }
        });

        let client = ServiceClient::with_pipe_name(&pipe_name);
        let (ver, pid) = client.ping().expect("Ping over test pipe must succeed");
        assert_eq!(ver, "test-1.0");
        assert_eq!(pid, 7777);
        server_thread
            .join()
            .expect("server thread must exit cleanly");

        // 2. Stalled server must trigger overlapped timeout + CancelIoEx without hanging.
        let stall_pipe_name = format!(r"\\.\pipe\rustmgr_svc_stall_test_{}", std::process::id());
        let wide_stall = to_wide_null(&stall_pipe_name);
        // SAFETY: Valid NUL-terminated pipe path for local stall test instance.
        let raw_stall = unsafe {
            CreateNamedPipeW(
                wide_stall.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                null(),
            )
        };
        let stall_pipe = OwnedHandle::new(raw_stall).expect("stall test pipe must create");
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);

        let stall_thread = std::thread::spawn(move || {
            // SAFETY: Valid owned pipe handle.
            let _ = unsafe { ConnectNamedPipe(stall_pipe.raw(), null_mut()) };
            // Hold pipe open without writing until client times out and signals release.
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
            unsafe {
                DisconnectNamedPipe(stall_pipe.raw());
            }
        });

        let fast_client = ServiceClient::with_pipe_and_timeouts(
            &stall_pipe_name,
            Duration::from_millis(300),
            Duration::from_millis(120),
        );
        let started = Instant::now();
        let err = fast_client
            .ping()
            .expect_err("stalled server must time out");
        let _ = done_tx.send(());
        stall_thread.join().expect("stall thread must exit cleanly");
        assert!(
            matches!(err, SysError::Timeout { .. }),
            "expected Timeout, got {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout must stay tightly bounded, took {:?}",
            started.elapsed()
        );
    }
}
