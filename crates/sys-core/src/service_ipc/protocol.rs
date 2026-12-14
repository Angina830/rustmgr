use std::io::{Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{Result, SysError};
use crate::ifeo::IfeoStatus;
use crate::inspector::{PebInfo, TokenInfo};
use crate::process::types::ProcessPriority;

use super::*;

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
