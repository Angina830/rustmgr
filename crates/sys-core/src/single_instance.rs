//! Single-instance enforcement via Named Mutex + Named Pipe IPC forwarding.
//!
//! Ensures only one primary `rustmgr` instance runs per user session. When a second
//! instance launches (for example via `Ctrl+Shift+Esc` or IFEO), it forwards its CLI
//! arguments over a session-scoped Named Pipe to the primary instance so the existing
//! window can focus immediately without spawning a duplicate process.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, SECURITY_ATTRIBUTES,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenSessionId, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    FILE_GENERIC_WRITE, FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent,
    SetEvent, WaitForMultipleObjects,
};

use crate::error::{Result, SysError};
use crate::win32::handle::{OwnedHandle, OwnedLocalAlloc};
use crate::win32::privilege::allow_any_set_foreground_window;
use crate::win32::strings::{from_wide_ptr, to_wide_null};

/// Default Named Mutex identifier for `rustmgr` single-instance locking (per-session via `Local\`).
pub const DEFAULT_MUTEX_NAME: &str = r"Local\rustmgr_single_instance_v1";
/// Default Named Pipe prefix for `rustmgr` single-instance activation forwarding.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\rustmgr_ipc_v1";

/// Maximum IPC message payload size in bytes (64 KiB).
const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;

/// Maximum time the IPC server waits for a connected client to finish writing a command payload.
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Polling interval while waiting for an exiting non-elevated instance to release the
/// single-instance mutex during a UAC elevation handoff.
const HANDOFF_RETRY_INTERVAL: Duration = Duration::from_millis(25);

/// Returns the current Windows session's isolated IPC pipe path (`\\.\pipe\rustmgr_ipc_v1_s{id}`).
///
/// Both non-elevated and UAC-elevated processes spawned for the same user desktop share the exact
/// same Windows session ID, while other interactive / RDP sessions stay cleanly isolated.
#[must_use]
pub fn default_session_pipe_name() -> String {
    match current_session_id() {
        Some(sid) => format!("{DEFAULT_PIPE_NAME}_s{sid}"),
        None => DEFAULT_PIPE_NAME.to_string(),
    }
}

/// Command sent from a secondary instance to the primary running instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcCommand {
    /// Bring the existing window to the foreground, optionally passing launch args.
    Activate { args: Vec<String> },
    /// Request the primary instance to invoke the native `taskmgr.exe` escape hatch.
    LaunchNativeTaskmgr,
    /// Custom serialized command payload for future UI/CLI extensions.
    Custom(String),
}

/// Result of attempting to acquire the single-instance lock.
pub enum SingleInstanceOutcome {
    /// This process is the primary instance; keep the guard alive for the app lifetime.
    Primary(SingleInstanceGuard),
    /// Another primary instance was already running and received our forwarded command.
    ForwardedToExisting,
}

/// Active primary-instance guard holding the Named Mutex and overlapped IPC listener thread.
pub struct SingleInstanceGuard {
    // Field declaration order matters: Rust runs `Drop::drop` first (signaling `shutdown_event`
    // and joining `listener_thread`, which closes the pipe handle), and ONLY THEN drops `_mutex`,
    // so a handoff successor waiting on the mutex never races an unclosed pipe handle.
    _mutex: OwnedHandle,
    shutdown: Arc<AtomicBool>,
    shutdown_event: Arc<OwnedHandle>,
    commands_rx: Receiver<IpcCommand>,
    listener_thread: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Acquires the default `rustmgr` single-instance mutex or forwards `command`
    /// to an already-running instance in the current session.
    pub fn acquire_or_forward(command: IpcCommand) -> Result<SingleInstanceOutcome> {
        let pipe_name = default_session_pipe_name();
        Self::acquire_or_forward_named(DEFAULT_MUTEX_NAME, &pipe_name, command)
    }

    /// Acquires the default `rustmgr` single-instance mutex while waiting up to `wait_timeout`
    /// for a departing instance (for example a non-elevated process handing off to a UAC-elevated
    /// replacement) to release its lock. If the existing instance stays alive past `wait_timeout`,
    /// forwards `command` to it instead.
    pub fn acquire_with_handoff(
        command: IpcCommand,
        wait_timeout: Duration,
    ) -> Result<SingleInstanceOutcome> {
        let pipe_name = default_session_pipe_name();
        Self::acquire_with_handoff_named(DEFAULT_MUTEX_NAME, &pipe_name, command, wait_timeout)
    }

    /// Acquires a custom-named single-instance mutex/pipe pair (useful for tests
    /// or multi-channel builds).
    pub fn acquire_or_forward_named(
        mutex_name: &str,
        pipe_name: &str,
        command: IpcCommand,
    ) -> Result<SingleInstanceOutcome> {
        Self::acquire_with_handoff_named(mutex_name, pipe_name, command, Duration::ZERO)
    }

    /// Acquires a custom-named single-instance mutex/pipe pair with a bounded handoff wait window.
    pub fn acquire_with_handoff_named(
        mutex_name: &str,
        pipe_name: &str,
        command: IpcCommand,
        wait_timeout: Duration,
    ) -> Result<SingleInstanceOutcome> {
        if mutex_name.is_empty() || pipe_name.is_empty() {
            return Err(SysError::InvalidInput(
                "mutex_name and pipe_name must be non-empty".to_string(),
            ));
        }

        let wide_mutex = to_wide_null(mutex_name);
        let sec_attrs = SameUserSecurityAttributes::for_current_user();
        let sa_ptr = sec_attrs
            .as_ref()
            .map_or(null(), SameUserSecurityAttributes::as_ptr);
        let deadline = Instant::now() + wait_timeout;

        loop {
            // SAFETY: `wide_mutex` is a valid NUL-terminated UTF-16 string; `sa_ptr` points to a
            // valid `SECURITY_ATTRIBUTES` kept alive by `sec_attrs` (or null fallback).
            let raw_mutex = unsafe { CreateMutexW(sa_ptr, 1, wide_mutex.as_ptr()) };
            // SAFETY: Reads thread-local error immediately after `CreateMutexW`.
            let last_err = unsafe { GetLastError() };

            let Some(mutex) = OwnedHandle::new(raw_mutex) else {
                if last_err == ERROR_ACCESS_DENIED {
                    // During over-the-shoulder UAC elevation or against an existing primary whose
                    // mutex denies `MUTANT_ALL_ACCESS`, wait until `deadline` for handoff and then
                    // try forwarding over the IPC pipe before reporting access denied.
                    if Instant::now() < deadline {
                        thread::sleep(HANDOFF_RETRY_INTERVAL);
                        continue;
                    }
                    if send_command_to_pipe(pipe_name, &command, 2_000).is_ok() {
                        return Ok(SingleInstanceOutcome::ForwardedToExisting);
                    }
                }
                return Err(SysError::from_win32(last_err, "CreateMutexW"));
            };

            if last_err == ERROR_ALREADY_EXISTS {
                // Release our handle immediately so we never keep the departing mutex alive.
                drop(mutex);
                if Instant::now() < deadline {
                    thread::sleep(HANDOFF_RETRY_INTERVAL);
                    continue;
                }
                send_command_to_pipe(pipe_name, &command, 2_000)?;
                return Ok(SingleInstanceOutcome::ForwardedToExisting);
            }

            // Create the exclusive overlapped pipe instance synchronously before returning so any
            // secondary instance connecting right away will not race with thread startup.
            let pipe = match create_pipe_instance(pipe_name) {
                Ok(p) => p,
                Err(err) => {
                    drop(mutex);
                    if Instant::now() < deadline {
                        thread::sleep(HANDOFF_RETRY_INTERVAL);
                        continue;
                    }
                    return Err(err);
                }
            };

            let shutdown_event = Arc::new(create_manual_reset_event()?);
            let shutdown = Arc::new(AtomicBool::new(false));
            let (tx, rx) = unbounded();

            let shutdown_clone = Arc::clone(&shutdown);
            let shutdown_event_clone = Arc::clone(&shutdown_event);
            let listener_thread = thread::Builder::new()
                .name("rustmgr-ipc-listener".to_string())
                .spawn(move || {
                    run_pipe_server(pipe, tx, shutdown_clone, shutdown_event_clone);
                })?;

            return Ok(SingleInstanceOutcome::Primary(Self {
                _mutex: mutex,
                shutdown,
                shutdown_event,
                commands_rx: rx,
                listener_thread: Some(listener_thread),
            }));
        }
    }

    /// Returns a receiver for commands forwarded by secondary instances.
    #[must_use]
    pub fn commands(&self) -> &Receiver<IpcCommand> {
        &self.commands_rx
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Signal the private Win32 shutdown Event so the overlapped pipe listener cancels any
        // pending `ConnectNamedPipe` / `ReadFile` and exits cleanly without touching the global
        // pipe namespace.
        // SAFETY: `shutdown_event` is a valid owned manual-reset Win32 Event handle.
        unsafe {
            SetEvent(self.shutdown_event.raw());
        }

        if let Some(handle) = self.listener_thread.take() {
            let _ = handle.join();
        }
    }
}

fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled, manual-reset Win32 event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW"))
}

/// Security attributes granting access to `SYSTEM`, `Administrators`, and the current user SID,
/// plus a Medium mandatory integrity label (`S:(ML;;NW;;;ME)`) whenever the current token runs at
/// Medium integrity or higher.
///
/// When an elevated (`High` IL) `rustmgr` instance owns the single-instance mutex and IPC pipe,
/// a later non-elevated (`Medium` IL) launch by the same user can still detect the primary
/// instance and forward `Activate` without spawning a duplicate window, while Low-IL /
/// AppContainer sandboxes and other non-admin users remain blocked.
struct SameUserSecurityAttributes {
    _sd: OwnedLocalAlloc,
    attrs: SECURITY_ATTRIBUTES,
}

impl SameUserSecurityAttributes {
    fn for_current_user() -> Option<Self> {
        let user_sid = current_user_sid_string()?;
        let include_medium_label = current_token_integrity_rid()
            .is_none_or(|rid| rid >= SECURITY_MANDATORY_MEDIUM_RID as u32);
        let sddl = build_same_user_sddl(&user_sid, include_medium_label);
        let wide_sddl = to_wide_null(&sddl);
        let mut sd: *mut c_void = null_mut();
        // SAFETY: `wide_sddl` is NUL-terminated UTF-16; `sd` receives a LocalAlloc'd descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        let sd_guard = OwnedLocalAlloc::new(sd)?;
        Some(Self {
            attrs: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
            _sd: sd_guard,
        })
    }

    fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attrs
    }
}

fn build_same_user_sddl(user_sid: &str, include_medium_label: bool) -> String {
    if include_medium_label {
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})S:(ML;;NW;;;ME)")
    } else {
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})")
    }
}

fn open_current_process_query_token() -> Option<OwnedHandle> {
    let mut raw_token = null_mut();
    // SAFETY: `GetCurrentProcess` pseudo-handle is always valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return None;
    }
    OwnedHandle::new(raw_token)
}

fn current_session_id() -> Option<u32> {
    let token = open_current_process_query_token()?;
    let mut session_id = 0u32;
    let mut ret_len = 0u32;
    // SAFETY: `session_id` matches `TokenSessionId` (`u32`) layout and size.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenSessionId,
            (&mut session_id as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
    };
    (ok != 0).then_some(session_id)
}

fn current_token_integrity_rid() -> Option<u32> {
    let token = open_current_process_query_token()?;
    let mut needed = 0u32;
    // SAFETY: Queries required buffer size for `TokenIntegrityLevel`.
    unsafe {
        GetTokenInformation(token.raw(), TokenIntegrityLevel, null_mut(), 0, &mut needed);
    }
    if (needed as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
        return None;
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: `buf` holds a Windows-populated `TOKEN_MANDATORY_LABEL`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>())).Label.Sid };
    if sid.is_null() {
        return None;
    }
    // SAFETY: `sid` is a valid mandatory integrity SID inside `buf`.
    let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
    if count_ptr.is_null() {
        return None;
    }
    // SAFETY: `count_ptr` points to the sub-authority count byte of `sid`.
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    // SAFETY: Last sub-authority of an integrity SID is its RID (e.g. 0x2000 for Medium).
    let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    // SAFETY: `rid_ptr` points to a valid `u32` sub-authority inside `sid`.
    Some(unsafe { *rid_ptr })
}

fn current_user_sid_string() -> Option<String> {
    let token = open_current_process_query_token()?;

    let mut needed = 0u32;
    // SAFETY: First call queries the required byte length for `TokenUser`.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return None;
    }

    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }

    // SAFETY: `buf` is 8-byte aligned and holds a Windows-populated `TOKEN_USER`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    if sid.is_null() {
        return None;
    }

    let mut wide_ptr: *mut u16 = null_mut();
    // SAFETY: `sid` points into `buf` and is a valid Win32 SID.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) } == 0 {
        return None;
    }
    let _sid_guard = OwnedLocalAlloc::new(wide_ptr.cast::<c_void>())?;
    // SAFETY: `wide_ptr` is a NUL-terminated UTF-16 string allocated by `ConvertSidToStringSidW`.
    let sid_str = unsafe { from_wide_ptr(wide_ptr) };
    (!sid_str.is_empty()).then_some(sid_str)
}

fn create_pipe_instance(pipe_name: &str) -> Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    let sec_attrs = SameUserSecurityAttributes::for_current_user();
    let sa_ptr = sec_attrs
        .as_ref()
        .map_or(null(), SameUserSecurityAttributes::as_ptr);
    // SAFETY: Valid NUL-terminated UTF-16 pipe name; `sa_ptr` stays valid for this call.
    // `FILE_FLAG_FIRST_PIPE_INSTANCE` ensures no duplicate server can squat on the same name,
    // `FILE_FLAG_OVERLAPPED` enables deterministic Event-based cancellation on shutdown, and
    // `PIPE_REJECT_REMOTE_CLIENTS` restricts IPC strictly to the local machine.
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            MAX_IPC_MESSAGE_BYTES as u32,
            0,
            sa_ptr,
        )
    };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateNamedPipeW"))
}

fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is valid; `ov` remains alive on caller's stack until `GetOverlappedResult`
    // confirms kernel I/O completion (`bWait = 1`).
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

fn read_ipc_message(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    shutdown_event: &OwnedHandle,
    shutdown: &AtomicBool,
) -> Option<Vec<u8>> {
    let mut payload = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + CLIENT_READ_TIMEOUT;

    while !shutdown.load(Ordering::SeqCst) {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            debug!("IPC client read timed out");
            return None;
        };

        // SAFETY: `io_event` is a valid manual-reset Win32 Event handle.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initializing `OVERLAPPED` is valid for Win32 overlapped I/O.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();
        // SAFETY: `chunk` and `ov` stay valid until synchronous completion or `GetOverlappedResult`.
        // Microsoft Docs require `lpNumberOfBytesRead = NULL` for overlapped `ReadFile` and reading
        // the transferred byte count via `GetOverlappedResult` (especially on synchronous
        // `ERROR_MORE_DATA` chunks).
        let ok = unsafe {
            ReadFile(
                pipe.raw(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                null_mut(),
                &mut ov,
            )
        };

        let mut bytes_read = 0u32;
        let mut more_data = false;
        let mut message_complete = false;

        if ok != 0 {
            // SAFETY: Synchronous overlapped completion; `GetOverlappedResult` reads `InternalHigh`.
            let _ = unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut bytes_read, 0) };
            message_complete = true;
        } else {
            // SAFETY: Reads thread-local Win32 error immediately after `ReadFile`.
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                let handles = [io_event.raw(), shutdown_event.raw()];
                let timeout_ms = remaining.as_millis().min(u128::from(u32::MAX - 1)) as u32;
                // SAFETY: `handles` contains two valid kernel event handles.
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
                if wait != WAIT_OBJECT_0 {
                    cancel_and_drain_overlapped(pipe, &ov);
                    return None;
                }
                // SAFETY: `io_event` was signaled so overlapped read has completed.
                let ov_ok = unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut bytes_read, 0) };
                if ov_ok != 0 {
                    message_complete = true;
                } else {
                    // SAFETY: Reads immediate error from `GetOverlappedResult`.
                    let ov_err = unsafe { GetLastError() };
                    if ov_err == ERROR_MORE_DATA {
                        more_data = true;
                    } else {
                        break;
                    }
                }
            } else if err == ERROR_MORE_DATA {
                // SAFETY: Synchronous partial message chunk; `GetOverlappedResult` populates
                // `bytes_read` even though it returns `FALSE` with `ERROR_MORE_DATA`.
                let _ = unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut bytes_read, 0) };
                more_data = true;
            } else {
                break;
            }
        }

        if bytes_read > 0 {
            let space = MAX_IPC_MESSAGE_BYTES.saturating_sub(payload.len());
            let take = (bytes_read as usize).min(space);
            payload.extend_from_slice(&chunk[..take]);
            if payload.len() >= MAX_IPC_MESSAGE_BYTES {
                break;
            }
        }

        if message_complete || !more_data {
            break;
        }
    }

    (!payload.is_empty()).then_some(payload)
}

fn run_pipe_server(
    pipe: OwnedHandle,
    tx: Sender<IpcCommand>,
    shutdown: Arc<AtomicBool>,
    shutdown_event: Arc<OwnedHandle>,
) {
    let io_event = match create_manual_reset_event() {
        Ok(ev) => ev,
        Err(err) => {
            warn!(error = %err, "failed to create IPC overlapped event");
            return;
        }
    };

    while !shutdown.load(Ordering::SeqCst) {
        // SAFETY: `io_event` is a valid manual-reset Win32 Event handle.
        unsafe {
            ResetEvent(io_event.raw());
        }
        // SAFETY: Zero-initializing `OVERLAPPED` is standard for Win32 overlapped I/O.
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = io_event.raw();

        // SAFETY: `pipe` is an owned overlapped named pipe handle; `ov` stays valid until wait completes.
        let connected = unsafe { ConnectNamedPipe(pipe.raw(), &mut ov) };
        if connected == 0 {
            // SAFETY: Reads immediate thread-local error after `ConnectNamedPipe`.
            let err = unsafe { GetLastError() };
            match err {
                ERROR_PIPE_CONNECTED => {}
                ERROR_IO_PENDING => {
                    let handles = [io_event.raw(), shutdown_event.raw()];
                    // SAFETY: Both event handles remain valid for the duration of the wait.
                    let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if wait != WAIT_OBJECT_0 {
                        cancel_and_drain_overlapped(&pipe, &ov);
                        break;
                    }
                    let mut dummy = 0u32;
                    // SAFETY: `io_event` signaled completion of `ConnectNamedPipe`.
                    if unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut dummy, 0) } == 0 {
                        continue;
                    }
                }
                _ => {
                    debug!(code = err, "ConnectNamedPipe ended without connection");
                    // SAFETY: Valid pipe handle.
                    unsafe {
                        DisconnectNamedPipe(pipe.raw());
                    }
                    continue;
                }
            }
        }

        if shutdown.load(Ordering::SeqCst) {
            // SAFETY: Valid pipe handle.
            unsafe {
                DisconnectNamedPipe(pipe.raw());
            }
            break;
        }

        if let Some(payload) = read_ipc_message(&pipe, &io_event, &shutdown_event, &shutdown) {
            match serde_json::from_slice::<IpcCommand>(&payload) {
                Ok(cmd) => {
                    let _ = tx.send(cmd);
                }
                Err(parse_err) => {
                    warn!(error = %parse_err, "discarded malformed IPC command");
                }
            }
        }

        // Disconnect client and immediately reuse the SAME pipe instance on the next iteration,
        // eliminating any zero-instance window where concurrent clients could get ERROR_FILE_NOT_FOUND.
        // SAFETY: Valid pipe handle.
        unsafe {
            DisconnectNamedPipe(pipe.raw());
        }
    }
}

/// Sends a single [`IpcCommand`] to a listening Named Pipe server.
pub fn send_command_to_pipe(pipe_name: &str, command: &IpcCommand, timeout_ms: u32) -> Result<()> {
    let payload = serde_json::to_vec(command)
        .map_err(|e| SysError::InvalidInput(format!("failed to serialize IpcCommand: {e}")))?;
    if payload.len() > MAX_IPC_MESSAGE_BYTES {
        return Err(SysError::InvalidInput(
            "serialized IpcCommand exceeds maximum IPC message size".to_string(),
        ));
    }

    let wide_pipe = to_wide_null(pipe_name);
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));

    let handle = loop {
        // SAFETY: `wide_pipe` is NUL-terminated UTF-16.
        let raw = unsafe {
            CreateFileW(
                wide_pipe.as_ptr(),
                FILE_GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if !raw.is_null() && raw != INVALID_HANDLE_VALUE {
            break OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("pipe handle"))?;
        }

        // SAFETY: Reads immediate error from `CreateFileW`.
        let err = unsafe { GetLastError() };
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(SysError::from_win32(
                err,
                format!("CreateFileW({pipe_name})"),
            ));
        };
        let remaining_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;

        if err == ERROR_PIPE_BUSY {
            // SAFETY: `wide_pipe` is NUL-terminated UTF-16; waits until the single server slot frees.
            let _ = unsafe { WaitNamedPipeW(wide_pipe.as_ptr(), remaining_ms) };
            continue;
        }
        if err == ERROR_FILE_NOT_FOUND {
            thread::sleep(Duration::from_millis(15).min(remaining));
            continue;
        }
        return Err(SysError::from_win32(
            err,
            format!("CreateFileW({pipe_name})"),
        ));
    };

    if matches!(command, IpcCommand::Activate { .. }) {
        // Grant the existing (potentially elevated) primary instance foreground activation permission
        // before handing control over, preventing Windows taskbar flashing.
        allow_any_set_foreground_window();
    }

    let mut written = 0u32;
    // SAFETY: `payload` is valid readable memory of `payload.len()` bytes.
    let ok = unsafe {
        WriteFile(
            handle.raw(),
            payload.as_ptr(),
            payload.len() as u32,
            &mut written,
            null_mut(),
        )
    };
    if ok == 0 || written as usize != payload.len() {
        return Err(SysError::last_win32("WriteFile(IPC pipe)"));
    }

    // SAFETY: `handle.raw()` is a valid open pipe handle.
    unsafe {
        FlushFileBuffers(handle.raw());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorDacl,
        LABEL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

    /// Extracts canonical `S-1-...` SID strings from every `ACCESS_ALLOWED_ACE` in `dacl`.
    fn dacl_allowed_sid_strings(dacl: *const ACL) -> Vec<String> {
        if dacl.is_null() {
            return Vec::new();
        }
        let mut size_info = ACL_SIZE_INFORMATION {
            AceCount: 0,
            AclBytesInUse: 0,
            AclBytesFree: 0,
        };
        // SAFETY: `dacl` is a valid Win32 ACL owned by the caller's security descriptor.
        let ok = unsafe {
            GetAclInformation(
                dacl,
                (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if ok == 0 {
            return Vec::new();
        }
        let mut sids = Vec::with_capacity(size_info.AceCount as usize);
        for idx in 0..size_info.AceCount {
            let mut ace_ptr: *mut c_void = null_mut();
            // SAFETY: `idx < size_info.AceCount` and `dacl` is a valid Win32 ACL.
            if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                continue;
            }
            // SAFETY: Every Win32 ACE begins with an `ACE_HEADER`.
            let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
            if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8 {
                continue;
            }
            // SAFETY: `AceType == ACCESS_ALLOWED_ACE_TYPE`, so `ace_ptr` points to an
            // `ACCESS_ALLOWED_ACE` whose `SidStart` field begins the embedded binary `SID`.
            let ace = ace_ptr.cast::<ACCESS_ALLOWED_ACE>();
            let sid_ptr = unsafe { std::ptr::addr_of!((*ace).SidStart).cast::<c_void>() };
            let mut wide_sid: *mut u16 = null_mut();
            // SAFETY: `sid_ptr` points to a valid binary Win32 `SID` embedded in the ACE.
            if unsafe { ConvertSidToStringSidW(sid_ptr.cast_mut(), &mut wide_sid) } != 0
                && let Some(_guard) = OwnedLocalAlloc::new(wide_sid.cast::<c_void>())
            {
                // SAFETY: `wide_sid` is a NUL-terminated UTF-16 string allocated by Windows.
                let s = unsafe { from_wide_ptr(wide_sid) };
                if !s.is_empty() {
                    sids.push(s);
                }
            }
        }
        sids
    }

    #[test]
    fn primary_receives_forwarded_command_and_shuts_down_cleanly() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_1");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_1");

        let primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("primary acquisition must succeed")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => {
                panic!("expected Primary outcome for fresh test mutex")
            }
        };

        let expected = IpcCommand::Activate {
            args: vec!["--tab=performance".to_string()],
        };
        let secondary =
            SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
                .expect("secondary forward must succeed");
        assert!(matches!(
            secondary,
            SingleInstanceOutcome::ForwardedToExisting
        ));

        let received = primary
            .commands()
            .recv_timeout(Duration::from_secs(2))
            .expect("primary must receive forwarded command");
        assert_eq!(received, expected);

        // Dropping primary must join the listener thread without hanging.
        drop(primary);
    }

    #[test]
    fn rejects_empty_names() {
        let res = SingleInstanceGuard::acquire_or_forward_named(
            "",
            r"\\.\pipe\x",
            IpcCommand::LaunchNativeTaskmgr,
        );
        assert!(res.is_err());

        let res_handoff = SingleInstanceGuard::acquire_with_handoff_named(
            r"Local\x",
            "",
            IpcCommand::LaunchNativeTaskmgr,
            Duration::from_millis(50),
        );
        assert!(res_handoff.is_err());
    }

    #[test]
    fn handoff_waits_for_departing_primary_and_takes_over_cleanly() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_handoff_ok");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_handoff_ok");

        let old_primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("initial primary must acquire")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected initial Primary"),
        };

        // Simulate the non-elevated primary releasing its guard shortly after spawning the
        // elevated replacement process.
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            drop(old_primary);
        });

        let new_primary = match SingleInstanceGuard::acquire_with_handoff_named(
            &mutex,
            &pipe,
            IpcCommand::Activate {
                args: vec!["--tab=services".to_string()],
            },
            Duration::from_secs(3),
        )
        .expect("handoff acquisition must succeed")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => {
                panic!("expected elevated replacement to take over Primary after handoff")
            }
        };

        releaser.join().expect("releaser thread must finish");

        // Verify the new primary actively accepts forwarded IPC commands.
        let expected = IpcCommand::Activate {
            args: vec!["--tab=details".to_string()],
        };
        let third = SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
            .expect("forwarding to replacement primary must succeed");
        assert!(matches!(third, SingleInstanceOutcome::ForwardedToExisting));
        let received = new_primary
            .commands()
            .recv_timeout(Duration::from_secs(2))
            .expect("replacement primary must receive forwarded command");
        assert_eq!(received, expected);

        drop(new_primary);
    }

    #[test]
    fn handoff_forwards_when_primary_stays_alive_past_timeout() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_handoff_timeout");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_handoff_timeout");

        let primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("primary must acquire")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
        };

        let expected = IpcCommand::Activate {
            args: vec!["--elevated-handoff".to_string()],
        };
        let outcome = SingleInstanceGuard::acquire_with_handoff_named(
            &mutex,
            &pipe,
            expected.clone(),
            Duration::from_millis(90),
        )
        .expect("handoff fallback forward must succeed");
        assert!(matches!(
            outcome,
            SingleInstanceOutcome::ForwardedToExisting
        ));

        let received = primary
            .commands()
            .recv_timeout(Duration::from_secs(2))
            .expect("existing primary must receive fallback Activate command");
        assert_eq!(received, expected);

        drop(primary);
    }

    #[test]
    fn concurrent_secondary_burst_forwards_every_command_without_pipe_race() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_burst");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_burst");

        let primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("primary must acquire")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
        };

        const CLIENT_COUNT: usize = 12;
        let barrier = Arc::new(std::sync::Barrier::new(CLIENT_COUNT));
        let mut handles = Vec::with_capacity(CLIENT_COUNT);
        for i in 0..CLIENT_COUNT {
            let m = mutex.clone();
            let p = pipe.clone();
            let b = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                b.wait();
                let outcome = SingleInstanceGuard::acquire_or_forward_named(
                    &m,
                    &p,
                    IpcCommand::Custom(format!("burst-{i}")),
                )
                .expect("concurrent secondary forward must never fail");
                assert!(matches!(
                    outcome,
                    SingleInstanceOutcome::ForwardedToExisting
                ));
            }));
        }

        for h in handles {
            h.join().expect("client thread must succeed");
        }

        let mut received = std::collections::HashSet::new();
        for _ in 0..CLIENT_COUNT {
            let cmd = primary
                .commands()
                .recv_timeout(Duration::from_secs(3))
                .expect("primary must receive every concurrent command");
            if let IpcCommand::Custom(tag) = cmd {
                received.insert(tag);
            }
        }
        assert_eq!(received.len(), CLIENT_COUNT);
        drop(primary);
    }

    #[test]
    fn large_ipc_message_over_4kib_transfers_without_truncation() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_large");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_large");

        let primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("primary must acquire")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
        };

        let big_arg = "x".repeat(16 * 1024);
        let expected = IpcCommand::Activate {
            args: vec!["--tab=services".to_string(), big_arg],
        };
        let outcome =
            SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
                .expect("16 KiB IPC message must forward cleanly");
        assert!(matches!(
            outcome,
            SingleInstanceOutcome::ForwardedToExisting
        ));

        let received = primary
            .commands()
            .recv_timeout(Duration::from_secs(2))
            .expect("primary must reassemble multi-chunk message");
        assert_eq!(received, expected);
        drop(primary);
    }

    #[test]
    fn drop_unblocks_promptly_even_when_client_holds_pipe_open_without_writing() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_stalled_client");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_stalled_client");

        let primary = match SingleInstanceGuard::acquire_or_forward_named(
            &mutex,
            &pipe,
            IpcCommand::Activate { args: vec![] },
        )
        .expect("primary must acquire")
        {
            SingleInstanceOutcome::Primary(guard) => guard,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
        };

        // Connect to the pipe and deliberately keep it open without writing any bytes.
        let wide_pipe = to_wide_null(&pipe);
        // SAFETY: Opens our test pipe without writing.
        let silent_client = OwnedHandle::new(unsafe {
            CreateFileW(
                wide_pipe.as_ptr(),
                FILE_GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        })
        .expect("silent client must connect to test pipe");

        // Give the server thread a moment to enter `ReadFile` on the silent client.
        thread::sleep(Duration::from_millis(50));

        let start = Instant::now();
        drop(primary);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "SingleInstanceGuard::drop took {:?} — shutdown event failed to cancel stalled read",
            start.elapsed()
        );
        drop(silent_client);
    }

    #[test]
    fn access_denied_on_existing_mutex_still_forwards_to_pipe() {
        let pid = std::process::id();
        let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_denied_forward");
        let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_denied_forward");

        // Create an existing mutex whose DACL denies `WRITE_DAC` / `MUTANT_ALL_ACCESS` to the
        // current user, forcing a subsequent `CreateMutexW` call to fail with `ERROR_ACCESS_DENIED`.
        let user_sid = current_user_sid_string().expect("current user SID must resolve");
        let tight_sddl = format!("D:(D;;GA;;;{user_sid})(A;;GA;;;SY)");
        let wide_sddl = to_wide_null(&tight_sddl);
        let mut sd: *mut c_void = null_mut();
        // SAFETY: Valid SDDL string.
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide_sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    null_mut(),
                )
            },
            0
        );
        let _sd_guard = OwnedLocalAlloc::new(sd).expect("SD must allocate");
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let wide_mutex = to_wide_null(&mutex);
        // SAFETY: Creates our test mutex with a restrictive DACL.
        let tight_mutex = OwnedHandle::new(unsafe { CreateMutexW(&sa, 1, wide_mutex.as_ptr()) })
            .expect("initial restrictive mutex must create");

        // Spin up a real pipe server matching that mutex.
        let pipe_handle = create_pipe_instance(&pipe).expect("test pipe must create");
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_event = Arc::new(create_manual_reset_event().expect("event"));
        let (tx, rx) = unbounded();
        let srv_shutdown = Arc::clone(&shutdown);
        let srv_event = Arc::clone(&shutdown_event);
        let srv_thread = thread::spawn(move || {
            run_pipe_server(pipe_handle, tx, srv_shutdown, srv_event);
        });

        let expected = IpcCommand::Activate {
            args: vec!["--tab=services".to_string()],
        };
        let outcome =
            SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
                .expect("ERROR_ACCESS_DENIED on mutex must still forward over IPC pipe");
        assert!(matches!(
            outcome,
            SingleInstanceOutcome::ForwardedToExisting
        ));
        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pipe server must receive forwarded Activate command");
        assert_eq!(received, expected);

        shutdown.store(true, Ordering::SeqCst);
        unsafe {
            SetEvent(shutdown_event.raw());
        }
        srv_thread.join().expect("server thread must finish");
        drop(tight_mutex);
    }

    #[test]
    fn same_user_security_descriptor_builds_valid_medium_il_sddl_and_applies_to_kernel_objects() {
        let sid = current_user_sid_string().expect("current user SID must resolve on Windows");
        assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");

        let sddl = build_same_user_sddl(&sid, true);
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains("(A;;GA;;;BA)"));
        assert!(sddl.contains(&format!("(A;;GA;;;{sid})")));
        assert!(sddl.ends_with("S:(ML;;NW;;;ME)"));
        assert!(!build_same_user_sddl(&sid, false).contains("S:(ML"));

        let attrs = SameUserSecurityAttributes::for_current_user()
            .expect("Medium-IL same-user security descriptor must compile cleanly");
        assert!(!attrs.attrs.lpSecurityDescriptor.is_null());
        assert_eq!(
            attrs.attrs.nLength as usize,
            size_of::<SECURITY_ATTRIBUTES>()
        );

        // Verify the live Windows kernel actually attaches the DACL + Medium-IL SACL to both a
        // Named Mutex and a Named Pipe.
        let pid = std::process::id();
        let mutex_name = to_wide_null(format!(r"Local\rustmgr_test_sddl_mutex_{pid}"));
        let pipe_name = format!(r"\\.\pipe\rustmgr_test_sddl_pipe_{pid}");
        // SAFETY: Creates temporary test mutex with `attrs`.
        let mutex =
            OwnedHandle::new(unsafe { CreateMutexW(attrs.as_ptr(), 1, mutex_name.as_ptr()) })
                .expect("mutex with Medium-IL SD must create");
        let pipe = create_pipe_instance(&pipe_name).expect("pipe with Medium-IL SD must create");

        for handle in [&mutex, &pipe] {
            let mut dacl: *mut ACL = null_mut();
            let mut sd: *mut c_void = null_mut();
            // SAFETY: Queries DACL + Mandatory Label from our own live kernel object.
            let rc = unsafe {
                GetSecurityInfo(
                    handle.raw(),
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    &mut dacl,
                    null_mut(),
                    &mut sd,
                )
            };
            assert_eq!(rc, 0, "GetSecurityInfo must succeed on test object");
            let _sd_guard = OwnedLocalAlloc::new(sd).expect("kernel SD must be non-null");

            // Inspect the binary DACL ACEs directly rather than substring-matching the SDDL text:
            // `ConvertSecurityDescriptorToStringSecurityDescriptorW` abbreviates built-in account
            // SIDs (such as Local Administrator `S-1-5-21-...-500` on GitHub Actions runners) to
            // two-letter SDDL aliases like `LA`, while `ConvertSidToStringSidW` on the ACE SID
            // always returns the exact canonical `S-1-...` SID string.
            let allowed_sids = dacl_allowed_sid_strings(dacl);
            assert!(
                allowed_sids.iter().any(|s| s == &sid),
                "kernel DACL should contain ACCESS_ALLOWED_ACE for current user SID {sid}, found {allowed_sids:?}"
            );
            assert!(
                allowed_sids.iter().any(|s| s == "S-1-5-18"),
                "kernel DACL should allow LocalSystem (S-1-5-18), found {allowed_sids:?}"
            );
            assert!(
                allowed_sids.iter().any(|s| s == "S-1-5-32-544"),
                "kernel DACL should allow Builtin Administrators (S-1-5-32-544), found {allowed_sids:?}"
            );

            let mut wide_out: *mut u16 = null_mut();
            // SAFETY: Converts queried SD back to SDDL string.
            let ok = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                    &mut wide_out,
                    null_mut(),
                )
            };
            assert_ne!(
                ok, 0,
                "ConvertSecurityDescriptorToStringSecurityDescriptorW"
            );
            let _str_guard =
                OwnedLocalAlloc::new(wide_out.cast::<c_void>()).expect("SDDL string allocated");
            // SAFETY: `wide_out` is a valid NUL-terminated UTF-16 string.
            let kernel_sddl = unsafe { from_wide_ptr(wide_out) };
            assert!(
                kernel_sddl.contains("ML;;NW;;;ME"),
                "kernel SACL should carry Medium Mandatory Label (NO_WRITE_UP): {kernel_sddl}"
            );
        }
    }

    #[test]
    fn binary_dacl_sid_extraction_resolves_sddl_local_admin_alias() {
        let wide_sddl = to_wide_null("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;LA)");
        let mut sd: *mut c_void = null_mut();
        // SAFETY: Valid SDDL string using well-known aliases (`SY`, `BA`, `LA`).
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide_sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    null_mut(),
                )
            },
            0
        );
        let _sd_guard = OwnedLocalAlloc::new(sd).expect("SD must allocate");

        let mut dacl_present = 0i32;
        let mut dacl: *mut ACL = null_mut();
        let mut dacl_defaulted = 0i32;
        // SAFETY: Queries DACL pointer from our valid self-relative SD.
        assert_ne!(
            unsafe {
                GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
            },
            0
        );
        assert_ne!(dacl_present, 0);

        let allowed = dacl_allowed_sid_strings(dacl);
        assert!(allowed.iter().any(|s| s == "S-1-5-18"));
        assert!(allowed.iter().any(|s| s == "S-1-5-32-544"));
        assert!(
            allowed
                .iter()
                .any(|s| s.starts_with("S-1-5-21-") && s.ends_with("-500")),
            "LA alias must expand to built-in local Administrator RID -500 SID, got {allowed:?}"
        );
    }

    #[test]
    fn default_session_pipe_name_is_session_scoped() {
        let name = default_session_pipe_name();
        assert!(
            name.starts_with(DEFAULT_PIPE_NAME),
            "unexpected session pipe name: {name}"
        );
        if let Some(sid) = current_session_id() {
            assert_eq!(name, format!("{DEFAULT_PIPE_NAME}_s{sid}"));
        }
    }
}
