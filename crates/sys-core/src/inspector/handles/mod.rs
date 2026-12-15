//! Open handle enumeration (`NtQuerySystemInformation(SystemExtendedHandleInformation)`)
//! with hang-proof bounded timeouts + `CancelSynchronousIo` on `NtQueryObject`, plus
//! "Who locks this file?" combining the Windows Restart Manager API and NT handle scanning.

mod enumerate;
mod file_locks;
mod object_name;
#[cfg(test)]
mod tests;

pub use enumerate::{
    count_process_handles_by_type, enumerate_process_handles, enumerate_process_handles_cancellable,
};
pub use file_locks::find_file_lockers;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

pub(super) const FILE_NAME_QUERY_TIMEOUT: Duration = Duration::from_millis(15);
/// Grace wait after `CancelSynchronousIo` to let the worker unwind cleanly.
pub(super) const CANCEL_GRACE_TIMEOUT: Duration = Duration::from_millis(15);
/// Hard cap on simultaneously stuck worker threads per scan so uncancellable drivers cannot leak threads.
pub(super) const MAX_ABANDONED_WORKERS: usize = 6;
/// Separate cap for `FILE_TYPE_PIPE` workers so hung synchronous pipes never starve disk/registry handles.
pub(super) const MAX_ABANDONED_PIPE_WORKERS: usize = 4;
/// Process-wide ceiling on simultaneously stuck non-pipe worker threads across repeated scans.
pub(super) const MAX_GLOBAL_ABANDONED_MAIN_WORKERS: usize = 16;
/// Separate process-wide ceiling on stuck `FILE_TYPE_PIPE` workers so hung synchronous named pipes
/// can NEVER exhaust or starve disk/registry/sync handle inspection across repeated scans.
pub(super) const MAX_GLOBAL_ABANDONED_PIPE_WORKERS: usize = 12;
/// Maximum number of handles detailed in a single per-process inspection pass.
pub(super) const MAX_DISPLAY_HANDLES: usize = 1_500;
/// Total wall-clock budget for a single process's handle scan.
pub(super) const PROCESS_HANDLE_SCAN_BUDGET: Duration = Duration::from_millis(1_500);
/// Total wall-clock budget for a system-wide file-lock handle scan.
pub(super) const FILE_LOCK_HANDLE_SCAN_BUDGET: Duration = Duration::from_millis(3_500);

pub(super) static GLOBAL_STUCK_MAIN_WORKERS: AtomicUsize = AtomicUsize::new(0);
pub(super) static GLOBAL_STUCK_PIPE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Global boot-stable cache mapping kernel `object_type_index` -> type name (e.g. `"File"`, `"Key"`).
pub(super) fn type_index_cache() -> &'static RwLock<FxHashMap<u16, String>> {
    static CACHE: OnceLock<RwLock<FxHashMap<u16, String>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(FxHashMap::default()))
}

/// Information about a single open kernel handle owned by a process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleInfo {
    /// Numeric handle value inside the target process (e.g. `0x004C`).
    pub handle_value: u64,
    /// Kernel object type index.
    pub object_type_index: u16,
    /// Resolved kernel object type name (e.g. `"File"`, `"Key"`, `"Event"`, `"Mutant"`, `"Section"`).
    pub object_type: String,
    /// Granted access mask (`ACCESS_MASK`).
    pub granted_access: u32,
    /// Resolved object name or DOS path (translated from NT device paths where applicable).
    pub name: Option<String>,
    /// `true` if querying this handle's name hit the safety timeout (e.g. hung synchronous named pipe).
    pub timed_out: bool,
}

/// Result of enumerating open handles for a single process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleScanResult {
    /// Inspected handles sorted with named `File` / `Key` objects first.
    pub handles: Vec<HandleInfo>,
    /// Total number of handles owned by this PID in `SystemExtendedHandleInformation`.
    pub total_handles: usize,
    /// `true` if `OpenProcess(PROCESS_DUP_HANDLE)` was denied (protected/elevated process).
    pub access_denied: bool,
    /// Number of handles safely skipped due to timeout on `NtQueryObject`.
    pub timed_out_count: usize,
    /// `true` if handle resolution stopped early due to display cap or time budget.
    pub truncated: bool,
}

/// How a file-locking process was detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileLockSource {
    RestartManager,
    HandleScan,
    Both,
}

/// A single process holding an open lock/handle on a queried file or directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLockerInfo {
    pub pid: u32,
    pub process_name: String,
    /// Friendly application name returned by Windows Restart Manager (when available).
    pub app_name: Option<String>,
    pub exe_path: Option<PathBuf>,
    pub source: FileLockSource,
    /// Specific handle values and resolved paths found via NT handle scan.
    pub matched_handles: Vec<(u64, String)>,
}
pub(super) fn cached_type_name(idx: u16) -> Option<String> {
    type_index_cache().read().get(&idx).cloned()
}

pub(super) fn cache_type_name(idx: u16, name: String) {
    type_index_cache().write().insert(idx, name);
}

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::error::{Result, STATUS_INFO_LENGTH_MISMATCH, SysError};
    pub(super) use crate::process::collector::query_system_process_buffer;
    pub use crate::process::metadata::query_process_exe_path;
    pub use crate::win32::handle::OwnedHandle;
    pub use crate::win32::ntapi::{
        OBJECT_NAME_INFORMATION_CLASS, OBJECT_TYPE_INFORMATION_CLASS,
        OBJECT_TYPES_INFORMATION_CLASS, ObjectNameInformation, ObjectTypeInformation,
        SYSTEM_EXTENDED_HANDLE_INFORMATION_CLASS, SystemHandleInformationExHeader,
        SystemHandleTableEntryInfoEx, SystemProcessInformation, UnicodeString, nt_success, ntapi,
    };
    pub use crate::win32::strings::{
        DosDeviceMapper, from_wide_null, strip_verbatim_prefix, to_wide_null,
    };
    pub use crossbeam_channel::{Sender, bounded};
    pub use parking_lot::RwLock;
    pub use rustc_hash::{FxHashMap, FxHashSet};
    pub use serde::{Deserialize, Serialize};
    pub use std::borrow::Cow;
    pub use std::ffi::c_void;
    pub use std::mem::size_of;
    pub use std::path::{Path, PathBuf};
    pub use std::ptr::{null, null_mut};
    pub use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
    pub use std::sync::{Arc, OnceLock};
    pub use std::thread;
    pub use std::time::{Duration, Instant};
    pub use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_MORE_DATA, HANDLE, NO_ERROR,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, GetFinalPathNameByHandleW,
        GetFullPathNameW, GetLongPathNameW, OPEN_EXISTING, VOLUME_NAME_NT,
    };
    pub use windows_sys::Win32::System::IO::CancelSynchronousIo;
    pub use windows_sys::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };
    pub use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetProcessId, GetThreadId, OpenProcess,
        PROCESS_DUP_HANDLE,
    };
}
