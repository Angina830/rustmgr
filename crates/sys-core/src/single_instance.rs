//! Single-instance enforcement via Named Mutex + Named Pipe IPC forwarding.
//!
//! Ensures only one primary `rustmgr` instance runs per user session. When a second
//! instance launches (for example via `Ctrl+Shift+Esc` or IFEO), it forwards its CLI
//! arguments over a Named Pipe to the primary instance so the existing window can
//! focus immediately without spawning a duplicate process.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, GetLastError,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::{from_wide_ptr, to_wide_null};

/// Default Named Mutex identifier for `rustmgr` single-instance locking.
pub const DEFAULT_MUTEX_NAME: &str = r"Local\rustmgr_single_instance_v1";
/// Default Named Pipe path for `rustmgr` single-instance activation forwarding.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\rustmgr_ipc_v1";

/// Maximum IPC message payload size in bytes (64 KiB).
const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;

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

/// Active primary-instance guard holding the Named Mutex and IPC listener thread.
pub struct SingleInstanceGuard {
    _mutex: OwnedHandle,
    pipe_name: String,
    shutdown: Arc<AtomicBool>,
    commands_rx: Receiver<IpcCommand>,
    listener_thread: Option<JoinHandle<()>>,
}

/// Polling interval while waiting for an exiting non-elevated instance to release the
/// single-instance mutex during a UAC elevation handoff.
const HANDOFF_RETRY_INTERVAL: Duration = Duration::from_millis(25);

impl SingleInstanceGuard {
    /// Acquires the default `rustmgr` single-instance mutex or forwards `command`
    /// to an already-running instance.
    pub fn acquire_or_forward(command: IpcCommand) -> Result<SingleInstanceOutcome> {
        Self::acquire_or_forward_named(DEFAULT_MUTEX_NAME, DEFAULT_PIPE_NAME, command)
    }

    /// Acquires the default `rustmgr` single-instance mutex while waiting up to `wait_timeout`
    /// for a departing instance (for example a non-elevated process handing off to a UAC-elevated
    /// replacement) to release its lock. If the existing instance stays alive past `wait_timeout`,
    /// forwards `command` to it instead.
    pub fn acquire_with_handoff(
        command: IpcCommand,
        wait_timeout: Duration,
    ) -> Result<SingleInstanceOutcome> {
        Self::acquire_with_handoff_named(
            DEFAULT_MUTEX_NAME,
            DEFAULT_PIPE_NAME,
            command,
            wait_timeout,
        )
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
            .map_or(std::ptr::null(), SameUserSecurityAttributes::as_ptr);
        let deadline = Instant::now() + wait_timeout;

        loop {
            // SAFETY: `wide_mutex` is a valid NUL-terminated UTF-16 string; `sa_ptr` points to a
            // valid `SECURITY_ATTRIBUTES` kept alive by `sec_attrs` (or null fallback).
            let raw_mutex = unsafe { CreateMutexW(sa_ptr, 1, wide_mutex.as_ptr()) };
            // SAFETY: Reads thread-local error immediately after `CreateMutexW`.
            let last_err = unsafe { GetLastError() };

            let Some(mutex) = OwnedHandle::new(raw_mutex) else {
                // During over-the-shoulder UAC elevation, the departing non-elevated instance under
                // another user account may still hold the mutex briefly; wait until it releases.
                if last_err == ERROR_ACCESS_DENIED && Instant::now() < deadline {
                    thread::sleep(HANDOFF_RETRY_INTERVAL);
                    continue;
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

            let pipe_name_owned = pipe_name.to_string();
            // Create the first pipe instance synchronously before returning so any secondary
            // instance connecting right away will not race with thread startup.
            let initial_pipe = match create_pipe_instance(&pipe_name_owned) {
                Ok(pipe) => pipe,
                Err(err) => {
                    drop(mutex);
                    if Instant::now() < deadline {
                        thread::sleep(HANDOFF_RETRY_INTERVAL);
                        continue;
                    }
                    return Err(err);
                }
            };

            let (tx, rx) = unbounded();
            let shutdown = Arc::new(AtomicBool::new(false));
            let shutdown_clone = Arc::clone(&shutdown);
            let pipe_name_thread = pipe_name_owned.clone();
            let listener_thread = thread::Builder::new()
                .name("rustmgr-ipc-listener".to_string())
                .spawn(move || {
                    run_pipe_server(pipe_name_thread, initial_pipe, tx, shutdown_clone);
                })?;

            return Ok(SingleInstanceOutcome::Primary(Self {
                _mutex: mutex,
                pipe_name: pipe_name_owned,
                shutdown,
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
        // Wake up any blocking `ConnectNamedPipe` by opening and immediately closing the pipe.
        let wide_pipe = to_wide_null(&self.pipe_name);
        // SAFETY: `wide_pipe` is NUL-terminated; brief open wakes our own server thread.
        let wake_handle = unsafe {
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
        let _ = OwnedHandle::new(wake_handle);

        if let Some(handle) = self.listener_thread.take() {
            let _ = handle.join();
        }
    }
}

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pointer was allocated by a Win32 `LocalAlloc`-family API (`Convert*`).
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// Security attributes granting access to `SYSTEM`, `Administrators`, and the current user SID
/// with a Medium mandatory integrity label (`S:(ML;;NW;;;ME)`).
///
/// When an elevated (`High` IL) `rustmgr` instance owns the single-instance mutex and IPC pipe,
/// a later non-elevated (`Medium` IL) launch by the same user can still detect the primary
/// instance and forward `Activate` without spawning a duplicate window, while Low-IL /
/// AppContainer sandboxes and other non-admin users remain blocked.
struct SameUserSecurityAttributes {
    _sd: LocalAllocGuard,
    attrs: SECURITY_ATTRIBUTES,
}

impl SameUserSecurityAttributes {
    fn for_current_user() -> Option<Self> {
        let user_sid = current_user_sid_string()?;
        let sddl = build_same_user_sddl(&user_sid);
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
        if ok == 0 || sd.is_null() {
            return None;
        }
        Some(Self {
            _sd: LocalAllocGuard(sd),
            attrs: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
        })
    }

    fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attrs
    }
}

fn build_same_user_sddl(user_sid: &str) -> String {
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})S:(ML;;NW;;;ME)")
}

fn current_user_sid_string() -> Option<String> {
    let mut raw_token = null_mut();
    // SAFETY: `GetCurrentProcess` pseudo-handle is always valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return None;
    }
    let token = OwnedHandle::new(raw_token)?;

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
    if unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) } == 0 || wide_ptr.is_null() {
        return None;
    }
    let _sid_guard = LocalAllocGuard(wide_ptr.cast::<c_void>());
    // SAFETY: `wide_ptr` is a NUL-terminated UTF-16 string allocated by `ConvertSidToStringSidW`.
    let sid_str = unsafe { from_wide_ptr(wide_ptr) };
    (!sid_str.is_empty()).then_some(sid_str)
}

fn create_pipe_instance(pipe_name: &str) -> Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    let sec_attrs = SameUserSecurityAttributes::for_current_user();
    let sa_ptr = sec_attrs
        .as_ref()
        .map_or(std::ptr::null(), SameUserSecurityAttributes::as_ptr);
    // SAFETY: Valid NUL-terminated UTF-16 pipe name; `sa_ptr` stays valid for this call.
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            0,
            MAX_IPC_MESSAGE_BYTES as u32,
            0,
            sa_ptr,
        )
    };
    OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateNamedPipeW"))
}

fn run_pipe_server(
    pipe_name: String,
    initial_pipe: OwnedHandle,
    tx: Sender<IpcCommand>,
    shutdown: Arc<AtomicBool>,
) {
    let mut current_pipe = Some(initial_pipe);

    while !shutdown.load(Ordering::SeqCst) {
        let pipe = match current_pipe.take() {
            Some(p) => p,
            None => match create_pipe_instance(&pipe_name) {
                Ok(p) => p,
                Err(err) => {
                    warn!(error = %err, "failed to create IPC named pipe instance");
                    break;
                }
            },
        };

        if shutdown.load(Ordering::SeqCst) {
            break;
        }

        // SAFETY: `pipe.raw()` is a valid owned named pipe handle; overlapped is null (blocking).
        let connected = unsafe { ConnectNamedPipe(pipe.raw(), null_mut()) };
        // SAFETY: Captures immediate error after `ConnectNamedPipe`.
        let err = unsafe { GetLastError() };
        if connected == 0 && err != ERROR_PIPE_CONNECTED {
            debug!(code = err, "ConnectNamedPipe ended without connection");
            continue;
        }

        if shutdown.load(Ordering::SeqCst) {
            // SAFETY: Valid pipe handle.
            unsafe {
                DisconnectNamedPipe(pipe.raw());
            }
            break;
        }

        let mut payload = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut bytes_read = 0u32;
            // SAFETY: `chunk` is valid writable memory of size `chunk.len()`.
            let ok = unsafe {
                ReadFile(
                    pipe.raw(),
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut bytes_read,
                    null_mut(),
                )
            };
            if bytes_read > 0 {
                let remaining = MAX_IPC_MESSAGE_BYTES.saturating_sub(payload.len());
                let take = (bytes_read as usize).min(remaining);
                payload.extend_from_slice(&chunk[..take]);
                if payload.len() >= MAX_IPC_MESSAGE_BYTES {
                    break;
                }
            }
            if ok == 0 || bytes_read == 0 {
                break;
            }
        }

        // SAFETY: Valid pipe handle.
        unsafe {
            DisconnectNamedPipe(pipe.raw());
        }

        if !payload.is_empty() {
            match serde_json::from_slice::<IpcCommand>(&payload) {
                Ok(cmd) => {
                    let _ = tx.send(cmd);
                }
                Err(parse_err) => {
                    warn!(error = %parse_err, "discarded malformed IPC command");
                }
            }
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
    // Wait briefly in case the primary instance is cycling pipe instances.
    // SAFETY: `wide_pipe` is NUL-terminated UTF-16.
    let _ = unsafe { WaitNamedPipeW(wide_pipe.as_ptr(), timeout_ms) };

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
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(SysError::last_win32(format!("CreateFileW({pipe_name})")));
    }
    let handle = OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("pipe handle"))?;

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
    fn same_user_security_descriptor_builds_valid_medium_il_sddl() {
        let sid = current_user_sid_string().expect("current user SID must resolve on Windows");
        assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");

        let sddl = build_same_user_sddl(&sid);
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains("(A;;GA;;;BA)"));
        assert!(sddl.contains(&format!("(A;;GA;;;{sid})")));
        assert!(sddl.ends_with("S:(ML;;NW;;;ME)"));

        let attrs = SameUserSecurityAttributes::for_current_user()
            .expect("Medium-IL same-user security descriptor must compile cleanly");
        assert!(!attrs.attrs.lpSecurityDescriptor.is_null());
        assert_eq!(
            attrs.attrs.nLength as usize,
            size_of::<SECURITY_ATTRIBUTES>()
        );
    }
}
