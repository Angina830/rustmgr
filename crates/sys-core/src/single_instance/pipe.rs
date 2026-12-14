use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use tracing::{debug, warn};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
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
use windows_sys::Win32::System::Threading::{INFINITE, ResetEvent, WaitForMultipleObjects};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::privilege::allow_any_set_foreground_window;
use crate::win32::strings::to_wide_null;

use super::security::*;
use super::*;

pub(super) fn create_pipe_instance(pipe_name: &str) -> Result<OwnedHandle> {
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

pub(super) fn cancel_and_drain_overlapped(pipe: &OwnedHandle, ov: &OVERLAPPED) {
    // SAFETY: `pipe` is valid; `ov` remains alive on caller's stack until `GetOverlappedResult`
    // confirms kernel I/O completion (`bWait = 1`).
    unsafe {
        let _ = CancelIoEx(pipe.raw(), ov);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(pipe.raw(), ov, &mut ignored, 1);
    }
}

pub(super) fn read_ipc_message(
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

pub(super) fn run_pipe_server(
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
