//! Overlapped hardened Named Pipe server (`\\.\pipe\rustmgr_svc_v1`) and
//! server-side timed IFEO escape-hatch auto-restore watchdog.

use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use sys_core::error::{Result, SysError};
use sys_core::ifeo::IfeoUnhookGuard;
use sys_core::service_ipc::{
    MAX_NATIVE_TASKMGR_WINDOW_MS, ServiceRequest, decode_frame_length, decode_frame_payload,
    encode_frame, error_response_from_sys_error,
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

/// Kernel buffer hint for the duplex Named Pipe (larger frames up to `MAX_FRAME_BYTES` stream across chunks).
const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

/// Maximum time the server waits for a verified client to finish sending a request frame.
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum time the server waits for a verified client to drain a response frame.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(3);

/// Brief idle wait after sending a response so the client cleanly reads the full buffer and
/// closes the pipe (`ERROR_BROKEN_PIPE`) before `DisconnectNamedPipe` tears it down.
const CLIENT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Hard upper bound on sequential requests over a single client pipe connection.
const MAX_REQUESTS_PER_CONNECTION: usize = 16;

/// Minimum allowed temporary IFEO escape-hatch unhook window in production (ms).
pub const MIN_UNHOOK_WINDOW_MS: u32 = 250;

// ============================================================================
// Server-Side Timed IFEO Escape-Hatch Watchdog
// ============================================================================

/// Active RAII lease returned by an [`IfeoWatchdogBackend`] when IFEO is temporarily unhooked.
pub trait IfeoUnhookLease: Send {
    /// Returns `true` if a `Debugger` value was actually unhooked and will be restored.
    fn was_hooked(&self) -> bool;
    /// Restores the snapshotted `Debugger` value immediately (idempotent).
    fn restore_now(&mut self) -> Result<()>;
}

/// Registry backend abstraction powering [`IfeoWatchdog`] (live HKLM in production, mock in tests).
pub trait IfeoWatchdogBackend: Send + Sync + 'static {
    /// Snapshots and temporarily removes the IFEO `Debugger` value.
    fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>>;
}

/// Live Windows registry lease wrapping [`IfeoUnhookGuard`] (auto-restores even on panic/drop).
struct LiveIfeoLease(IfeoUnhookGuard);

impl IfeoUnhookLease for LiveIfeoLease {
    fn was_hooked(&self) -> bool {
        self.0.was_hooked()
    }

    fn restore_now(&mut self) -> Result<()> {
        self.0.restore_now()
    }
}

/// Production registry backend delegating to [`IfeoUnhookGuard::acquire`].
struct LiveIfeoBackend;

impl IfeoWatchdogBackend for LiveIfeoBackend {
    fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>> {
        let guard = IfeoUnhookGuard::acquire()?;
        Ok(Box::new(LiveIfeoLease(guard)))
    }
}

/// Metadata returned when [`IfeoWatchdog::begin_unhook`] grants a bounded temporary window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogLeaseGrant {
    /// Non-zero opaque lease token passed back to `EndNativeTaskmgrLaunch` (0 if IFEO was inactive).
    pub token: u64,
    /// Actual bounded server-side timeout in milliseconds before forced auto-restore.
    pub expires_in_ms: u32,
    /// `true` if IFEO was active and temporarily unhooked; `false` if IFEO was already disabled.
    pub was_hooked: bool,
}

struct ActiveUnhookState {
    token: u64,
    deadline: Instant,
    lease: Box<dyn IfeoUnhookLease>,
}

struct WatchdogShared {
    active: Option<ActiveUnhookState>,
    stopping: bool,
}

/// Server-side watchdog guaranteeing that any temporary IFEO escape-hatch unhook is
/// AUTOMATICALLY restored:
/// 1. Immediately when the client calls `EndNativeTaskmgrLaunch`,
/// 2. Automatically upon deadline expiration (hard-capped at [`MAX_NATIVE_TASKMGR_WINDOW_MS`])
///    even if the UI client crashes or hangs, AND
/// 3. Immediately upon service shutdown or [`Drop`].
pub struct IfeoWatchdog {
    backend: Arc<dyn IfeoWatchdogBackend>,
    min_window: Duration,
    max_window: Duration,
    next_token: AtomicU64,
    state: Arc<(Mutex<WatchdogShared>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl IfeoWatchdog {
    /// Starts the production IFEO watchdog backed by the live HKLM registry.
    pub fn new() -> Result<Self> {
        Self::with_backend_and_bounds(
            Arc::new(LiveIfeoBackend),
            Duration::from_millis(u64::from(MIN_UNHOOK_WINDOW_MS)),
            Duration::from_millis(u64::from(MAX_NATIVE_TASKMGR_WINDOW_MS)),
        )
    }

    /// Starts a watchdog with an explicit backend and `[min_window, max_window]` duration bounds.
    pub fn with_backend_and_bounds(
        backend: Arc<dyn IfeoWatchdogBackend>,
        min_window: Duration,
        max_window: Duration,
    ) -> Result<Self> {
        let state = Arc::new((
            Mutex::new(WatchdogShared {
                active: None,
                stopping: false,
            }),
            Condvar::new(),
        ));

        let worker_state = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("rustmgr-svc-ifeo-watchdog".to_string())
            .spawn(move || run_watchdog_loop(&worker_state))?;

        Ok(Self {
            backend,
            min_window,
            max_window,
            next_token: AtomicU64::new(1),
            state,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// Snapshots and temporarily unhooks IFEO under a hard server-side watchdog timer.
    pub fn begin_unhook(&self, requested: Duration) -> Result<WatchdogLeaseGrant> {
        let clamped = requested.clamp(self.min_window, self.max_window);
        let expires_in_ms = clamped.as_millis().min(u128::from(u32::MAX)) as u32;

        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock();
        if guard.stopping {
            return Err(SysError::Service {
                name: sys_core::service_ipc::SERVICE_NAME.to_string(),
                code: 0,
                context: "service is shutting down; refusing new IFEO unhook lease".to_string(),
            });
        }

        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + clamped;

        if let Some(existing) = guard.active.as_mut() {
            // Preserve the original snapshotted Debugger lease while issuing a fresh token
            // and resetting the bounded watchdog deadline.
            existing.token = token;
            existing.deadline = deadline;
            cvar.notify_all();
            return Ok(WatchdogLeaseGrant {
                token,
                expires_in_ms,
                was_hooked: true,
            });
        }

        let lease = self.backend.acquire_unhook()?;
        if !lease.was_hooked() {
            return Ok(WatchdogLeaseGrant {
                token: 0,
                expires_in_ms,
                was_hooked: false,
            });
        }

        guard.active = Some(ActiveUnhookState {
            token,
            deadline,
            lease,
        });
        cvar.notify_all();

        Ok(WatchdogLeaseGrant {
            token,
            expires_in_ms,
            was_hooked: true,
        })
    }

    /// Ends an active unhook lease matching `token` and restores the snapshotted `Debugger`
    /// value immediately.
    ///
    /// Returns `Ok(true)` if an active lease was restored, or `Ok(false)` if no matching active
    /// lease existed (for example already auto-restored by the watchdog or IFEO was inactive).
    pub fn end_unhook(&self, token: u64) -> Result<bool> {
        if token == 0 {
            return Ok(false);
        }
        let mut taken: Option<ActiveUnhookState> = None;
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            if guard
                .active
                .as_ref()
                .is_some_and(|active| active.token == token)
            {
                taken = guard.active.take();
                cvar.notify_all();
            }
        }
        if let Some(mut active) = taken {
            active.lease.restore_now()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Immediately restores any active temporary IFEO unhook regardless of token
    /// (called prior to explicit `EnableIfeo` / `DisableIfeo` and during service shutdown).
    pub fn restore_now_if_active(&self) -> Result<bool> {
        let taken = {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            let entry = guard.active.take();
            if entry.is_some() {
                cvar.notify_all();
            }
            entry
        };
        if let Some(mut active) = taken {
            active.lease.restore_now()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns `true` if a temporary IFEO unhook lease is currently armed.
    #[cfg(test)]
    #[must_use]
    pub fn has_active_lease(&self) -> bool {
        self.state.0.lock().active.is_some()
    }

    /// Stops the watchdog thread cleanly and guarantees any active temporary IFEO unhook
    /// is restored before returning.
    pub fn shutdown(&self) {
        let pending = {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            guard.stopping = true;
            cvar.notify_all();
            guard.active.take()
        };

        if let Some(mut active) = pending
            && let Err(err) = active.lease.restore_now()
        {
            warn!(
                token = active.token,
                error = %err,
                "failed to restore active IFEO lease during watchdog shutdown"
            );
        }

        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IfeoWatchdog {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_watchdog_loop(shared: &(Mutex<WatchdogShared>, Condvar)) {
    let (lock, cvar) = shared;
    let mut guard = lock.lock();
    loop {
        if guard.stopping {
            if let Some(mut active) = guard.active.take() {
                drop(guard);
                if let Err(err) = active.lease.restore_now() {
                    warn!(error = %err, "watchdog failed to restore IFEO on stop");
                }
                return;
            }
            return;
        }

        let Some(deadline) = guard.active.as_ref().map(|a| a.deadline) else {
            cvar.wait(&mut guard);
            continue;
        };

        let now = Instant::now();
        if now >= deadline {
            if let Some(mut active) = guard.active.take() {
                // Release mutex while performing registry I/O.
                drop(guard);
                warn!(
                    token = active.token,
                    "temporary IFEO escape-hatch lease expired without EndNativeTaskmgrLaunch; auto-restoring Debugger"
                );
                if let Err(err) = active.lease.restore_now() {
                    warn!(
                        token = active.token,
                        error = %err,
                        "watchdog auto-restore of IFEO Debugger failed"
                    );
                }
                guard = lock.lock();
            }
        } else {
            let _ = cvar.wait_until(&mut guard, deadline);
        }
    }
}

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

enum AcceptOutcome {
    Connected,
    Shutdown,
    Retry,
}

enum IoOutcome {
    Complete,
    Disconnected,
    Timeout,
    Shutdown,
    Error(SysError),
}

fn create_hardened_pipe_instance(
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

fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled manual-reset Win32 Event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW(server_io)"))
}

fn disconnect_pipe(pipe: &OwnedHandle) {
    // SAFETY: `pipe` is a valid owned server-side Named Pipe handle.
    unsafe {
        let _ = DisconnectNamedPipe(pipe.raw());
    }
}

fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is valid and `ov` stays alive on the caller's stack until
    // `GetOverlappedResult(..., bWait = 1)` confirms kernel cancellation/completion.
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

fn accept_client(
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

fn serve_verified_connection(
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

fn write_response_frame(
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

fn is_pipe_disconnect_error(code: u32) -> bool {
    matches!(
        code,
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_OPERATION_ABORTED
    )
}

fn overlapped_read_exact_interruptible(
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

fn overlapped_write_all_interruptible(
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;
    use sys_core::service_ipc::{ServiceClient, ServiceResponse};
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    /// In-memory mock registry backend for deterministic watchdog unit tests (never touches HKLM).
    pub(crate) struct MockIfeoBackend {
        current_debugger: Arc<Mutex<Option<String>>>,
        restore_count: Arc<AtomicU64>,
    }

    impl MockIfeoBackend {
        pub(crate) fn new(initial: Option<String>) -> Self {
            Self {
                current_debugger: Arc::new(Mutex::new(initial)),
                restore_count: Arc::new(AtomicU64::new(0)),
            }
        }

        pub(crate) fn current(&self) -> Option<String> {
            self.current_debugger.lock().clone()
        }

        pub(crate) fn restore_count(&self) -> u64 {
            self.restore_count.load(Ordering::SeqCst)
        }
    }

    struct MockLease {
        saved: Option<String>,
        restored: bool,
        target: Arc<Mutex<Option<String>>>,
        restore_count: Arc<AtomicU64>,
    }

    impl IfeoUnhookLease for MockLease {
        fn was_hooked(&self) -> bool {
            self.saved.is_some()
        }

        fn restore_now(&mut self) -> Result<()> {
            if !self.restored {
                if let Some(ref val) = self.saved {
                    *self.target.lock() = Some(val.clone());
                    self.restore_count.fetch_add(1, Ordering::SeqCst);
                }
                self.restored = true;
            }
            Ok(())
        }
    }

    impl Drop for MockLease {
        fn drop(&mut self) {
            let _ = self.restore_now();
        }
    }

    impl IfeoWatchdogBackend for MockIfeoBackend {
        fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>> {
            let saved = self.current_debugger.lock().take();
            let restored = saved.is_none();
            Ok(Box::new(MockLease {
                saved,
                restored,
                target: Arc::clone(&self.current_debugger),
                restore_count: Arc::clone(&self.restore_count),
            }))
        }
    }

    #[test]
    fn watchdog_auto_restores_after_timeout_when_client_never_sends_end() {
        let initial = r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#.to_string();
        let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
        let watchdog = IfeoWatchdog::with_backend_and_bounds(
            Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
            Duration::from_millis(20),
            Duration::from_millis(120),
        )
        .expect("watchdog starts");

        // Request 10 seconds -> must be clamped to max_window (120ms).
        let grant = watchdog
            .begin_unhook(Duration::from_secs(10))
            .expect("begin_unhook");
        assert!(grant.was_hooked);
        assert_ne!(grant.token, 0);
        assert_eq!(grant.expires_in_ms, 120);
        assert_eq!(
            backend.current(),
            None,
            "IFEO must be unhooked while lease is active"
        );
        assert!(watchdog.has_active_lease());

        // Wait for watchdog auto-restore (no `end_unhook` called — simulates crashed UI client).
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && backend.current().is_none() {
            thread::sleep(Duration::from_millis(15));
        }

        assert_eq!(
            backend.current().as_deref(),
            Some(initial.as_str()),
            "watchdog MUST automatically restore exact snapshotted Debugger value"
        );
        assert_eq!(backend.restore_count(), 1);
        assert!(!watchdog.has_active_lease());
    }

    #[test]
    fn watchdog_restores_early_on_matching_token_and_ignores_stale_token() {
        let initial = r#""C:\Tools\rustmgr.exe" --ifeo-launched"#.to_string();
        let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
        let watchdog = IfeoWatchdog::with_backend_and_bounds(
            Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
            Duration::from_millis(20),
            Duration::from_secs(5),
        )
        .expect("watchdog starts");

        let g1 = watchdog
            .begin_unhook(Duration::from_secs(3))
            .expect("first begin");
        assert_eq!(backend.current(), None);

        // Overlapping begin issues fresh token while preserving the original saved Debugger.
        let g2 = watchdog
            .begin_unhook(Duration::from_secs(3))
            .expect("second begin");
        assert_ne!(g1.token, g2.token);
        assert_eq!(backend.current(), None);

        // Stale token g1 must NOT prematurely restore g2's active lease.
        assert!(!watchdog.end_unhook(g1.token).expect("stale end"));
        assert_eq!(backend.current(), None);
        assert!(watchdog.has_active_lease());

        // Matching token g2 restores immediately.
        assert!(watchdog.end_unhook(g2.token).expect("matching end"));
        assert_eq!(backend.current().as_deref(), Some(initial.as_str()));
        assert_eq!(backend.restore_count(), 1);
    }

    #[test]
    fn watchdog_restores_immediately_on_shutdown() {
        let initial = r#""C:\Tools\rustmgr.exe" --ifeo-launched"#.to_string();
        let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
        let watchdog = IfeoWatchdog::with_backend_and_bounds(
            Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
            Duration::from_millis(20),
            Duration::from_secs(5),
        )
        .expect("watchdog starts");

        let grant = watchdog
            .begin_unhook(Duration::from_secs(5))
            .expect("begin_unhook");
        assert!(grant.was_hooked);
        assert_eq!(backend.current(), None);

        let start = Instant::now();
        watchdog.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "watchdog shutdown must complete well under 1s"
        );
        assert_eq!(backend.current().as_deref(), Some(initial.as_str()));
        assert_eq!(backend.restore_count(), 1);
    }

    #[test]
    fn watchdog_noop_when_ifeo_is_disabled() {
        let backend = Arc::new(MockIfeoBackend::new(None));
        let watchdog = IfeoWatchdog::with_backend_and_bounds(
            Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
            Duration::from_millis(20),
            Duration::from_millis(500),
        )
        .expect("watchdog starts");

        let grant = watchdog
            .begin_unhook(Duration::from_millis(100))
            .expect("begin_unhook when disabled");
        assert!(!grant.was_hooked);
        assert_eq!(grant.token, 0);
        assert!(!watchdog.end_unhook(0).expect("end_unhook(0)"));
        assert_eq!(backend.restore_count(), 0);
    }

    #[test]
    fn named_pipe_server_roundtrips_verified_client_and_stops_within_one_second() {
        let pid = std::process::id();
        let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_roundtrip");
        let self_exe = std::env::current_exe().expect("current_exe");

        let backend = Arc::new(MockIfeoBackend::new(Some(
            r#""C:\App\rustmgr.exe" --ifeo-launched"#.to_string(),
        )));
        let watchdog = Arc::new(
            IfeoWatchdog::with_backend_and_bounds(
                Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
                Duration::from_millis(20),
                Duration::from_secs(5),
            )
            .expect("watchdog"),
        );

        let server = ServiceServer::bind_with_watchdog(
            pipe_name.clone(),
            ClientPolicy::for_test_exe(self_exe),
            watchdog,
        )
        .expect("hardened pipe server must bind cleanly");

        let shutdown = ShutdownSignal::new().expect("shutdown signal");
        let server_shutdown = Arc::clone(&shutdown);
        let server_thread = thread::spawn(move || server.run(server_shutdown));

        let client = ServiceClient::with_pipe_and_timeouts(
            pipe_name,
            Duration::from_secs(2),
            Duration::from_secs(2),
        );

        // 1. Ping round-trip
        let (ver, svc_pid) = client
            .ping()
            .expect("Ping must succeed for verified client");
        assert_eq!(ver, env!("CARGO_PKG_VERSION"));
        assert_eq!(svc_pid, pid);

        // 2. Protected process rejection over live Named Pipe
        let err = client
            .terminate_process(4, false)
            .expect_err("terminating PID 4 must be rejected");
        assert!(err.is_access_denied());

        // 3. Escape-hatch begin -> shutdown auto-restores IFEO without client calling End!
        let (token, _expires) = client
            .begin_native_taskmgr_launch(5_000)
            .expect("begin_native_taskmgr_launch");
        assert_ne!(token, 0);
        assert_eq!(backend.current(), None);

        // Signal graceful stop -> must cancel overlapped ConnectNamedPipe and restore IFEO < 1s.
        let stop_start = Instant::now();
        shutdown.trigger();
        server_thread.join().expect("server thread exits cleanly");
        assert!(
            stop_start.elapsed() < Duration::from_secs(1),
            "service stop took too long: {:?}",
            stop_start.elapsed()
        );
        assert!(
            backend.current().is_some(),
            "active temporary IFEO unhook MUST be restored on server shutdown"
        );
    }

    #[test]
    fn named_pipe_server_rejects_unauthorized_caller_executable() {
        let pid = std::process::id();
        let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_reject");

        // Expect a sibling `rustmgr.exe` inside a directory where our test runner binary is NOT `rustmgr.exe`.
        let fake_service_exe = PathBuf::from(r"C:\Windows\System32\rustmgr-svc.exe");
        let policy = ClientPolicy::sibling_rustmgr(&fake_service_exe).expect("policy");
        let watchdog = Arc::new(
            IfeoWatchdog::with_backend_and_bounds(
                Arc::new(MockIfeoBackend::new(None)),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
            .expect("watchdog"),
        );

        let server = ServiceServer::bind_with_watchdog(pipe_name.clone(), policy, watchdog)
            .expect("pipe binds");
        let shutdown = ShutdownSignal::new().expect("shutdown");
        let server_shutdown = Arc::clone(&shutdown);
        let server_thread = thread::spawn(move || server.run(server_shutdown));

        let client = ServiceClient::with_pipe_and_timeouts(
            pipe_name,
            Duration::from_secs(2),
            Duration::from_secs(2),
        );
        // Connecting from the test runner binary (not sibling `rustmgr.exe`) must fail immediately.
        let res = client.send(&ServiceRequest::Ping);
        assert!(
            !matches!(res, Ok(ServiceResponse::Pong { .. })),
            "unauthorized executable MUST NOT receive Pong, got {res:?}"
        );

        shutdown.trigger();
        server_thread.join().expect("server exits cleanly");
    }

    #[test]
    fn named_pipe_first_instance_flag_blocks_squatting() {
        let pid = std::process::id();
        let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_no_squat");
        let self_exe = std::env::current_exe().expect("current_exe");

        let make_wd = || {
            Arc::new(
                IfeoWatchdog::with_backend_and_bounds(
                    Arc::new(MockIfeoBackend::new(None)),
                    Duration::from_millis(20),
                    Duration::from_millis(500),
                )
                .expect("watchdog"),
            )
        };

        let first = ServiceServer::bind_with_watchdog(
            pipe_name.clone(),
            ClientPolicy::for_test_exe(self_exe.clone()),
            make_wd(),
        )
        .expect("first pipe instance must bind cleanly");

        let second = ServiceServer::bind_with_watchdog(
            pipe_name,
            ClientPolicy::for_test_exe(self_exe),
            make_wd(),
        );
        // A duplicate `CreateNamedPipeW` on an existing name must always fail. The exact code
        // depends on `nMaxInstances` and the caller's token: when the instance limit (1) is
        // already reached Windows reports `ERROR_PIPE_BUSY` (231), which is what an elevated
        // Administrator (e.g. the `windows-latest` CI runner) observes, while
        // `FILE_FLAG_FIRST_PIPE_INSTANCE` collisions / DACL denials surface as
        // `ERROR_ACCESS_DENIED` (5) for a standard user.
        match second {
            Err(err) => assert!(
                err.is_access_denied()
                    || matches!(
                        err,
                        SysError::Win32 { code, .. } if code == ERROR_PIPE_BUSY
                    ),
                "expected AccessDenied or ERROR_PIPE_BUSY on duplicate pipe instance, got {err:?}"
            ),
            Ok(_) => {
                panic!("duplicate pipe instance MUST fail due to FILE_FLAG_FIRST_PIPE_INSTANCE")
            }
        }

        drop(first);
    }
}
