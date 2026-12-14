//! Single-instance enforcement via Named Mutex + Named Pipe IPC forwarding.
//!
//! Ensures only one primary `rustmgr` instance runs per user session. When a second
//! instance launches (for example via `Ctrl+Shift+Esc` or IFEO), it forwards its CLI
//! arguments over a session-scoped Named Pipe to the primary instance so the existing
//! window can focus immediately without spawning a duplicate process.

mod pipe;
mod security;
#[cfg(test)]
mod tests;

pub use pipe::send_command_to_pipe;
use pipe::{create_pipe_instance, run_pipe_server};
use security::{SameUserSecurityAttributes, current_session_id};

use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, SetEvent};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::to_wide_null;

/// Default Named Mutex identifier for `rustmgr` single-instance locking (per-session via `Local\`).
pub const DEFAULT_MUTEX_NAME: &str = r"Local\rustmgr_single_instance_v1";
/// Default Named Pipe prefix for `rustmgr` single-instance activation forwarding.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\rustmgr_ipc_v1";

/// Maximum IPC message payload size in bytes (64 KiB).
pub(super) const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;

/// Maximum time the IPC server waits for a connected client to finish writing a command payload.
pub(super) const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Polling interval while waiting for an exiting non-elevated instance to release the
/// single-instance mutex during a UAC elevation handoff.
pub(super) const HANDOFF_RETRY_INTERVAL: Duration = Duration::from_millis(25);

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

pub(super) fn create_manual_reset_event() -> Result<OwnedHandle> {
    // SAFETY: Creates an unnamed, initially non-signaled, manual-reset Win32 event.
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW"))
}

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::error::{Result, SysError};
    pub use crate::win32::handle::{OwnedHandle, OwnedLocalAlloc};
    pub use crate::win32::privilege::allow_any_set_foreground_window;
    pub use crate::win32::strings::{from_wide_ptr, to_wide_null};
    pub use crossbeam_channel::{Receiver, Sender, unbounded};
    pub use serde::{Deserialize, Serialize};
    pub use std::ffi::c_void;
    pub use std::mem::{size_of, zeroed};
    pub use std::ptr::{null, null_mut};
    pub use std::sync::Arc;
    pub use std::sync::atomic::{AtomicBool, Ordering};
    pub use std::thread::{self, JoinHandle};
    pub use std::time::{Duration, Instant};
    pub use tracing::{debug, warn};
    pub use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
        ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0,
    };
    pub use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    pub use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, SECURITY_ATTRIBUTES,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenSessionId,
        TokenUser,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        FILE_GENERIC_WRITE, FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile,
        WriteFile,
    };
    pub use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    pub use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT, WaitNamedPipeW,
    };
    pub use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
    pub use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent,
        SetEvent, WaitForMultipleObjects,
    };
}
