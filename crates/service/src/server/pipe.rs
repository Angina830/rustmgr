use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Instant;

use sys_core::error::{Result, SysError};
use sys_core::service_ipc::{
    ServiceRequest, decode_frame_length, decode_frame_payload, encode_frame,
    error_response_from_sys_error,
};
use sys_core::win32::handle::OwnedHandle;
use sys_core::win32::strings::to_wide_null;
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, GetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, WaitForMultipleObjects,
};

use crate::handlers::RequestHandler;
use crate::scm::ShutdownSignal;
use crate::security::{ClientPolicy, PipeSecurityAttributes, VerifiedClient};

use super::watchdog::*;
use super::*;

// ============================================================================
// Overlapped Hardened Named Pipe Server
// ============================================================================

/// Hardened overlapped Named Pipe server serving `rustmgr.exe` IPC requests.
pub struct ServiceServer {
    pipe_name: String,
    pipe: OwnedHandle,
    client_policy: Arc<ClientPolicy>,
    watchdog: Arc<IfeoWatchdog>,
    handler: RequestHandler,
}

impl ServiceServer {
    /// Creates and binds the hardened Named Pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE`,
    /// `PIPE_REJECT_REMOTE_CLIENTS`, and the strict SDDL + Medium-IL mandatory label.
    pub fn bind(pipe_name: String, client_policy: ClientPolicy) -> Result<Self> {
        let watchdog = Arc::new(IfeoWatchdog::new()?);
        Self::bind_with_watchdog(pipe_name, client_policy, watchdog)
    }

    /// Binds the hardened Named Pipe using a pre-constructed [`IfeoWatchdog`] (used by tests).
    pub fn bind_with_watchdog(
        pipe_name: String,
        client_policy: ClientPolicy,
        watchdog: Arc<IfeoWatchdog>,
    ) -> Result<Self> {
        if pipe_name.is_empty() {
            return Err(SysError::InvalidInput(
                "service pipe name must be non-empty".to_string(),
            ));
        }
        let security = PipeSecurityAttributes::service_default()?;
        let pipe = create_hardened_pipe_instance(&pipe_name, &security)?;
        let client_policy = Arc::new(client_policy);
        let handler = RequestHandler::new(Arc::clone(&client_policy), Arc::clone(&watchdog));
        Ok(Self {
            pipe_name,
            pipe,
            client_policy,
            watchdog,
            handler,
        })
    }

    /// Runs the overlapped accept/verify/dispatch loop until `shutdown` is signaled.
    ///
    /// Cancels any pending overlapped I/O immediately via `CancelIoEx` and guarantees
    /// restoration of any active temporary IFEO escape-hatch unhook before returning.
    pub fn run(self, shutdown: Arc<ShutdownSignal>) {
        info!(pipe = %self.pipe_name, "hardened service Named Pipe server listening");

        let io_event = match create_manual_reset_event() {
            Ok(ev) => ev,
            Err(err) => {
                warn!(error = %err, "failed to create overlapped I/O event for pipe server");
                self.watchdog.shutdown();
                return;
            }
        };

        while !shutdown.is_requested() {
            match accept_client(&self.pipe, &io_event, &shutdown) {
                AcceptOutcome::Connected => {}
                AcceptOutcome::Shutdown => break,
                AcceptOutcome::Retry => {
                    disconnect_pipe(&self.pipe);
                    continue;
                }
            }

            if shutdown.is_requested() {
                disconnect_pipe(&self.pipe);
                break;
            }

            // MANDATORY CALLER VERIFICATION BEFORE READING ANY CLIENT BYTES.
            match self.client_policy.verify_connected_client(&self.pipe) {
                Ok(verified) => {
                    serve_verified_connection(
                        &self.pipe,
                        &io_event,
                        &shutdown,
                        &self.handler,
                        &verified,
                    );
                }
                Err(err) => {
                    warn!(error = %err, "closing pipe connection after caller verification failure");
                }
            }

            // Disconnect and immediately reuse the same exclusive pipe instance on the next
            // iteration so there is zero zero-instance window and zero squatting surface.
            disconnect_pipe(&self.pipe);
        }

        // Guarantee any active temporary IFEO unhook is restored prior to reporting SERVICE_STOPPED.
        self.watchdog.shutdown();
        info!(pipe = %self.pipe_name, "hardened service Named Pipe server stopped cleanly");
    }
}

pub(super) enum AcceptOutcome {
    Connected,
    Shutdown,
    Retry,
}

pub(super) enum IoOutcome {
    Complete,
    Disconnected,
    Timeout,
    Shutdown,
    Error(SysError),
}

pub(super) fn create_hardened_pipe_instance(
    pipe_name: &str,
    security: &PipeSecurityAttributes,
) -> Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    // SAFETY: `wide` is NUL-terminated UTF-16; `security.as_ptr()` stays valid for this call.
    // - `FILE_FLAG_FIRST_PIPE_INSTANCE` prevents pipe squatting.
    // - `FILE_FLAG_OVERLAPPED` enables deterministic Event-based `CancelIoEx` on stop.
    // - `PIPE_REJECT_REMOTE_CLIENTS` blocks all remote SMB/network connections.
    // - `nMaxInstances = 1` prevents any secondary instance from ever being created.
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            security.as_ptr(),
        )
    };
    OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("CreateNamedPipeW({pipe_name})")))
}

pub(super) fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled manual-reset Win32 Event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW(server_io)"))
}

pub(super) fn disconnect_pipe(pipe: &OwnedHandle) {
    // SAFETY: `pipe` is a valid owned server-side Named Pipe handle.
    unsafe {
        let _ = DisconnectNamedPipe(pipe.raw());
    }
}

pub(super) fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is valid and `ov` stays alive on the caller's stack until
    // `GetOverlappedResult(..., bWait = 1)` confirms kernel cancellation/completion.
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

pub(super) fn accept_client(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown: &ShutdownSignal,
) -> AcceptOutcome {
    // SAFETY: `io_event` is a valid manual-reset Win32 Event.
    unsafe {
        ResetEvent(io_event.raw());
    }
    // SAFETY: Zero-initialization is standard for Win32 `OVERLAPPED`.
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = io_event.raw();

    // SAFETY: `pipe` is an owned overlapped Named Pipe handle; `ov` stays pinned until wait ends.
    let connected = unsafe { ConnectNamedPipe(pipe.raw(), &mut ov) };
    if connected != 0 {
        return AcceptOutcome::Connected;
    }

    // SAFETY: Reads immediate thread-local Win32 error after `ConnectNamedPipe`.
    let err = unsafe { GetLastError() };
    match err {
        ERROR_PIPE_CONNECTED => AcceptOutcome::Connected,
        ERROR_IO_PENDING => {
            let handles = [io_event.raw(), shutdown.event_handle()];
            // SAFETY: Both event handles remain valid for the duration of the wait.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if wait != WAIT_OBJECT_0 {
                cancel_and_drain_overlapped(pipe, &ov);
                return AcceptOutcome::Shutdown;
            }
            let mut dummy = 0u32;
            // SAFETY: `io_event` signaled overlapped completion of `ConnectNamedPipe`.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut dummy, 0) } == 0 {
                return AcceptOutcome::Retry;
            }
            AcceptOutcome::Connected
        }
        _ => {
            debug!(code = err, "ConnectNamedPipe ended without connection");
            AcceptOutcome::Retry
        }
    }
}

pub(super) fn serve_verified_connection(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown: &ShutdownSignal,
    handler: &RequestHandler,
    client: &VerifiedClient,
) {
    for req_idx in 0..MAX_REQUESTS_PER_CONNECTION {
        if shutdown.is_requested() {
            break;
        }

        let read_timeout = if req_idx == 0 {
            CLIENT_READ_TIMEOUT
        } else {
            CLIENT_DRAIN_TIMEOUT
        };
        let read_deadline = Instant::now() + read_timeout;

        let mut header = [0u8; 4];
        match overlapped_read_exact_interruptible(
            pipe,
            io_event,
            shutdown,
            &mut header,
            read_deadline,
        ) {
            IoOutcome::Complete => {}
            IoOutcome::Disconnected | IoOutcome::Shutdown => break,
            IoOutcome::Timeout => {
                if req_idx == 0 {
                    debug!(
                        client_pid = client.pid,
                        "timed out waiting for client request header"
                    );
                }
                break;
            }
            IoOutcome::Error(err) => {
                debug!(client_pid = client.pid, error = %err, "pipe read error on header");
                break;
            }
        }

        let payload_len = match decode_frame_length(header) {
            Ok(len) => len,
            Err(err) => {
                warn!(client_pid = client.pid, error = %err, "rejected invalid IPC frame length");
                let _ = write_response_frame(
                    pipe,
                    io_event,
                    shutdown,
                    &error_response_from_sys_error(&err),
                );
                break;
            }
        };

        let mut payload = vec![0u8; payload_len];
        let payload_deadline = Instant::now() + CLIENT_READ_TIMEOUT;
        match overlapped_read_exact_interruptible(
            pipe,
            io_event,
            shutdown,
            &mut payload,
            payload_deadline,
        ) {
            IoOutcome::Complete => {}
            IoOutcome::Disconnected | IoOutcome::Shutdown => break,
            IoOutcome::Timeout => {
                debug!(
                    client_pid = client.pid,
                    "timed out reading client request payload"
                );
                break;
            }
            IoOutcome::Error(err) => {
                debug!(client_pid = client.pid, error = %err, "pipe read error on payload");
                break;
            }
        }

        let request = match decode_frame_payload::<ServiceRequest>(&payload) {
            Ok(req) => req,
            Err(err) => {
                warn!(client_pid = client.pid, error = %err, "rejected malformed IPC request JSON");
                let _ = write_response_frame(
                    pipe,
                    io_event,
                    shutdown,
                    &error_response_from_sys_error(&err),
                );
                break;
            }
        };

        let response = handler.handle(request, client);
        if !write_response_frame(pipe, io_event, shutdown, &response) {
            break;
        }
    }
}

pub(super) fn write_response_frame(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown: &ShutdownSignal,
    response: &sys_core::service_ipc::ServiceResponse,
) -> bool {
    let frame = match encode_frame(response) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "failed to encode service IPC response frame");
            return false;
        }
    };
    let deadline = Instant::now() + CLIENT_WRITE_TIMEOUT;
    matches!(
        overlapped_write_all_interruptible(pipe, io_event, shutdown, &frame, deadline),
        IoOutcome::Complete
    )
}

pub(super) fn is_pipe_disconnect_error(code: u32) -> bool {
    matches!(
        code,
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_OPERATION_ABORTED
    )
}

pub(super) fn overlapped_read_exact_interruptible(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown: &ShutdownSignal,
    mut buf: &mut [u8],
    deadline: Instant,
) -> IoOutcome {
    while !buf.is_empty() {
        if shutdown.is_requested() {
            return IoOutcome::Shutdown;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return IoOutcome::Timeout;
        };

        // SAFETY: `io_event` is a valid manual-reset Win32 Event.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initialization is valid for `OVERLAPPED`.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();

        let chunk_len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` and `ov` stay pinned until synchronous completion or `GetOverlappedResult`.
        let ok = unsafe { ReadFile(pipe.raw(), buf.as_mut_ptr(), chunk_len, null_mut(), &mut ov) };

        let mut bytes_read = 0u32;
        if ok != 0 {
            // SAFETY: Synchronous completion; extract transferred byte count.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut bytes_read, 0) } == 0 {
                // SAFETY: Immediate error lookup.
                let err = unsafe { GetLastError() };
                return if is_pipe_disconnect_error(err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(
                        err,
                        "GetOverlappedResult(ReadFile sync)",
                    ))
                };
            }
        } else {
            // SAFETY: Immediate error after `ReadFile`.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return if is_pipe_disconnect_error(err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(err, "ReadFile(service pipe)"))
                };
            }

            let handles = [io_event.raw(), shutdown.event_handle()];
            let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
            // SAFETY: Both event handles remain valid for the duration of the wait.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, wait_ms) };
            if wait != WAIT_OBJECT_0 {
                cancel_and_drain_overlapped(pipe, &ov);
                return if shutdown.is_requested() {
                    IoOutcome::Shutdown
                } else {
                    IoOutcome::Timeout
                };
            }

            // SAFETY: `io_event` was signaled so overlapped read completed.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut bytes_read, 0) } == 0 {
                // SAFETY: Immediate error lookup.
                let ov_err = unsafe { GetLastError() };
                return if is_pipe_disconnect_error(ov_err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(
                        ov_err,
                        "GetOverlappedResult(ReadFile)",
                    ))
                };
            }
        }

        if bytes_read == 0 {
            return IoOutcome::Disconnected;
        }
        let advance = (bytes_read as usize).min(buf.len());
        buf = &mut buf[advance..];
    }
    IoOutcome::Complete
}

pub(super) fn overlapped_write_all_interruptible(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown: &ShutdownSignal,
    mut buf: &[u8],
    deadline: Instant,
) -> IoOutcome {
    while !buf.is_empty() {
        if shutdown.is_requested() {
            return IoOutcome::Shutdown;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return IoOutcome::Timeout;
        };

        // SAFETY: `io_event` is a valid manual-reset Win32 Event.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initialization is valid for `OVERLAPPED`.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();

        let chunk_len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` and `ov` stay pinned until synchronous completion or `GetOverlappedResult`.
        let ok = unsafe { WriteFile(pipe.raw(), buf.as_ptr(), chunk_len, null_mut(), &mut ov) };

        let mut written = 0u32;
        if ok != 0 {
            // SAFETY: Synchronous completion; read actual transferred byte count.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut written, 0) } == 0 {
                // SAFETY: Immediate error lookup.
                let err = unsafe { GetLastError() };
                return if is_pipe_disconnect_error(err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(
                        err,
                        "GetOverlappedResult(WriteFile sync)",
                    ))
                };
            }
        } else {
            // SAFETY: Immediate error after `WriteFile`.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return if is_pipe_disconnect_error(err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(err, "WriteFile(service pipe)"))
                };
            }

            let handles = [io_event.raw(), shutdown.event_handle()];
            let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
            // SAFETY: Both event handles remain valid for the duration of the wait.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, wait_ms) };
            if wait != WAIT_OBJECT_0 {
                cancel_and_drain_overlapped(pipe, &ov);
                return if shutdown.is_requested() {
                    IoOutcome::Shutdown
                } else {
                    IoOutcome::Timeout
                };
            }

            // SAFETY: `io_event` was signaled so overlapped write completed.
            if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut written, 0) } == 0 {
                // SAFETY: Immediate error lookup.
                let ov_err = unsafe { GetLastError() };
                return if is_pipe_disconnect_error(ov_err) {
                    IoOutcome::Disconnected
                } else {
                    IoOutcome::Error(SysError::from_win32(
                        ov_err,
                        "GetOverlappedResult(WriteFile)",
                    ))
                };
            }
        }

        if written == 0 {
            return IoOutcome::Disconnected;
        }
        buf = &buf[(written as usize).min(buf.len())..];
    }
    IoOutcome::Complete
}
