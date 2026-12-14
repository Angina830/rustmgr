use std::io::ErrorKind;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ,
    GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::error::{Result, SysError};
use crate::ifeo::IfeoStatus;
use crate::process::types::ProcessPriority;
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::to_wide_null;

use super::protocol::*;
use super::*;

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

pub(super) fn expect_ok(op: &str, response: ServiceResponse) -> Result<()> {
    match response {
        ServiceResponse::Ok => Ok(()),
        ServiceResponse::Error { code, message } => Err(sys_error_from_response(&code, &message)),
        other => Err(unexpected_response(op, &other)),
    }
}

pub(super) fn unexpected_response(op: &str, response: &ServiceResponse) -> SysError {
    SysError::Service {
        name: SERVICE_NAME.to_string(),
        code: 0,
        context: format!("unexpected response to {op}: {response:?}"),
    }
}

pub(super) fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled manual-reset Win32 Event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW(service_ipc)"))
}

pub(super) fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is an owned valid handle; `ov` lives on the caller's stack until
    // `GetOverlappedResult(..., bWait = 1)` confirms kernel completion or cancellation.
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

pub(super) fn overlapped_write_all(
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

pub(super) fn overlapped_read_exact(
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
