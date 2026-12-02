//! Structured error types for `sys-core`.

use thiserror::Error;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GetLastError,
};

/// Common result type returned by `sys-core` operations.
pub type Result<T> = std::result::Result<T, SysError>;

/// NTSTATUS value for `STATUS_ACCESS_DENIED` (0xC0000022).
pub const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
/// NTSTATUS value for `STATUS_INFO_LENGTH_MISMATCH` (0xC0000004).
pub const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
/// NTSTATUS value for `STATUS_BUFFER_TOO_SMALL` (0xC0000023).
pub const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
/// NTSTATUS value for `STATUS_BUFFER_OVERFLOW` (0x80000005).
pub const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;
/// NTSTATUS value for `STATUS_INVALID_CID` (0xC000000B).
pub const STATUS_INVALID_CID: i32 = 0xC000_000Bu32 as i32;
/// NTSTATUS value for `STATUS_PROCESS_IS_TERMINATING` (0xC000010A).
pub const STATUS_PROCESS_IS_TERMINATING: i32 = 0xC000_010Au32 as i32;

/// Structured error returned by Windows telemetry, inspection, and control APIs.
#[derive(Debug, Error)]
pub enum SysError {
    /// Operation denied due to insufficient privileges or Protected Process Light (PPL).
    #[error("access denied during {context}")]
    AccessDenied { context: String },

    /// Requested target (process, thread, service, file, registry entry) was not found.
    #[error("not found: {context}")]
    NotFound { context: String },

    /// Operation exceeded its safety timeout (e.g. synchronous pipe in `NtQueryObject`).
    #[error("operation timed out during {context}")]
    Timeout { context: String },

    /// Win32 API failure with raw error code.
    #[error("Win32 error {code} (0x{code:08X}) during {context}")]
    Win32 { code: u32, context: String },

    /// Native NTAPI failure with raw `NTSTATUS`.
    #[error("NTSTATUS 0x{status:08X} during {context}")]
    NtStatus { status: i32, context: String },

    /// PDH performance counter failure.
    #[error("PDH error 0x{status:08X} during {context}")]
    Pdh { status: u32, context: String },

    /// Registry operation failed.
    #[error("registry error {code} on '{path}' during {context}")]
    Registry {
        path: String,
        code: u32,
        context: String,
    },

    /// Windows Service Control Manager operation failed.
    #[error("service '{name}' error {code} during {context}")]
    Service {
        name: String,
        code: u32,
        context: String,
    },

    /// Another primary instance of `rustmgr` is already running.
    #[error("another instance of rustmgr is already running")]
    AlreadyRunning,

    /// Invalid caller input or configuration.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Standard I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl SysError {
    /// Captures `GetLastError()` and maps common error codes to semantic variants.
    #[must_use]
    pub fn last_win32(context: impl Into<String>) -> Self {
        // SAFETY: `GetLastError` has no preconditions and reads thread-local state.
        let code = unsafe { GetLastError() };
        Self::from_win32(code, context)
    }

    /// Maps an explicit Win32 error code into a [`SysError`].
    #[must_use]
    pub fn from_win32(code: u32, context: impl Into<String>) -> Self {
        let context = context.into();
        match code {
            ERROR_ACCESS_DENIED => Self::AccessDenied { context },
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Self::NotFound { context },
            _ => Self::Win32 { code, context },
        }
    }

    /// Maps an `NTSTATUS` error into a [`SysError`].
    #[must_use]
    pub fn from_ntstatus(status: i32, context: impl Into<String>) -> Self {
        let context = context.into();
        match status {
            STATUS_ACCESS_DENIED => Self::AccessDenied { context },
            STATUS_INVALID_CID | STATUS_PROCESS_IS_TERMINATING => Self::NotFound { context },
            _ => Self::NtStatus { status, context },
        }
    }

    /// Maps a Windows Registry `WIN32_ERROR` code into a [`SysError`].
    #[must_use]
    pub fn from_registry(code: u32, path: impl Into<String>, context: impl Into<String>) -> Self {
        let path = path.into();
        let context = context.into();
        match code {
            ERROR_ACCESS_DENIED => Self::AccessDenied {
                context: format!("{context} ({path})"),
            },
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Self::NotFound {
                context: format!("{context} ({path})"),
            },
            _ => Self::Registry {
                path,
                code,
                context,
            },
        }
    }

    /// Returns `true` if this error indicates insufficient privileges or PPL protection.
    #[must_use]
    pub fn is_access_denied(&self) -> bool {
        matches!(self, Self::AccessDenied { .. })
    }

    /// Returns `true` if this error indicates the target does not exist or already exited.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_access_denied_and_not_found() {
        assert!(SysError::from_win32(ERROR_ACCESS_DENIED, "OpenProcess").is_access_denied());
        assert!(SysError::from_win32(ERROR_FILE_NOT_FOUND, "Query").is_not_found());
        assert!(SysError::from_ntstatus(STATUS_ACCESS_DENIED, "NtQuery").is_access_denied());
        assert!(SysError::from_ntstatus(STATUS_INVALID_CID, "NtOpen").is_not_found());
        assert!(
            SysError::from_registry(ERROR_ACCESS_DENIED, "HKLM\\foo", "write").is_access_denied()
        );
    }
}
