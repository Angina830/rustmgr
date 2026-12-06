//! Open handle enumeration (`NtQuerySystemInformation(SystemExtendedHandleInformation)`)
//! with hang-proof bounded timeouts + `CancelSynchronousIo` on `NtQueryObject`, plus
//! "Who locks this file?" combining the Windows Restart Manager API and NT handle scanning.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, bounded};
use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_MORE_DATA, HANDLE, NO_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessId, GetThreadId, OpenProcess, PROCESS_DUP_HANDLE,
};

use crate::error::{Result, STATUS_INFO_LENGTH_MISMATCH, SysError};
use crate::process::collector::query_system_process_buffer;
use crate::process::metadata::query_process_exe_path;
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    OBJECT_NAME_INFORMATION_CLASS, OBJECT_TYPE_INFORMATION_CLASS, OBJECT_TYPES_INFORMATION_CLASS,
    ObjectNameInformation, ObjectTypeInformation, SYSTEM_EXTENDED_HANDLE_INFORMATION_CLASS,
    SystemHandleInformationExHeader, SystemHandleTableEntryInfoEx, SystemProcessInformation,
    UnicodeString, nt_success, ntapi,
};
use crate::win32::strings::{DosDeviceMapper, from_wide_null, strip_verbatim_prefix, to_wide_null};

/// Per-handle timeout for `NtQueryObject(ObjectNameInformation)` on `File` handles.
const FILE_NAME_QUERY_TIMEOUT: Duration = Duration::from_millis(15);
/// Grace wait after `CancelSynchronousIo` to let the worker unwind cleanly.
const CANCEL_GRACE_TIMEOUT: Duration = Duration::from_millis(15);
/// Hard cap on simultaneously stuck worker threads per scan so uncancellable drivers cannot leak threads.
const MAX_ABANDONED_WORKERS: usize = 6;
/// Separate cap for `FILE_TYPE_PIPE` workers so hung synchronous pipes never starve disk/registry handles.
const MAX_ABANDONED_PIPE_WORKERS: usize = 4;
/// Process-wide ceiling on simultaneously stuck non-pipe worker threads across repeated scans.
const MAX_GLOBAL_ABANDONED_MAIN_WORKERS: usize = 16;
/// Separate process-wide ceiling on stuck `FILE_TYPE_PIPE` workers so hung synchronous named pipes
/// can NEVER exhaust or starve disk/registry/sync handle inspection across repeated scans.
const MAX_GLOBAL_ABANDONED_PIPE_WORKERS: usize = 12;
/// Maximum number of handles detailed in a single per-process inspection pass.
const MAX_DISPLAY_HANDLES: usize = 1_500;
/// Total wall-clock budget for a single process's handle scan.
const PROCESS_HANDLE_SCAN_BUDGET: Duration = Duration::from_millis(1_500);
/// Total wall-clock budget for a system-wide file-lock handle scan.
const FILE_LOCK_HANDLE_SCAN_BUDGET: Duration = Duration::from_millis(3_500);

static GLOBAL_STUCK_MAIN_WORKERS: AtomicUsize = AtomicUsize::new(0);
static GLOBAL_STUCK_PIPE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Safely decodes a kernel [`UnicodeString`] only if its UTF-16 byte range lies strictly within `buf`.
fn decode_unicode_string_in_buf(us: &UnicodeString, buf: &[u8]) -> String {
    if us.buffer.is_null() || us.length < 2 {
        return String::new();
    }
    let base = buf.as_ptr() as usize;
    let end = base.saturating_add(buf.len());
    let ptr = us.buffer as usize;
    let byte_len = usize::from(us.length) & !1;
    if byte_len == 0 || ptr < base || ptr.checked_add(byte_len).is_none_or(|e| e > end) {
        return String::new();
    }
    let start_off = ptr - base;
    let wide: Vec<u16> = buf[start_off..start_off + byte_len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    from_wide_null(&wide)
}

/// Global boot-stable cache mapping kernel `object_type_index` -> type name (e.g. `"File"`, `"Key"`).
fn type_index_cache() -> &'static RwLock<FxHashMap<u16, String>> {
    static CACHE: OnceLock<RwLock<FxHashMap<u16, String>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(FxHashMap::default()))
}

/// Populates [`type_index_cache`] once per process via unprivileged
/// `NtQueryObject(NULL, ObjectTypesInformation)` so even protected processes (e.g. `MsMpEng.exe`,
/// `System`) immediately show real kernel object types (`File`, `Key`, `Event`, `Mutant`, ...)
/// on a cold start instead of raw `Type #N` placeholders.
fn ensure_type_index_cache_populated() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let Ok(api) = ntapi() else {
            return;
        };
        let mut buf = vec![0u8; 32 * 1024];
        let mut ret_len = 0u32;
        let mut ok = false;
        for _ in 0..4 {
            // SAFETY: `ObjectTypesInformation` with a null handle enumerates all kernel object types.
            let status = unsafe {
                (api.NtQueryObject)(
                    null_mut(),
                    OBJECT_TYPES_INFORMATION_CLASS,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len() as u32,
                    &mut ret_len,
                )
            };
            if nt_success(status) {
                ok = true;
                break;
            }
            if status == STATUS_INFO_LENGTH_MISMATCH {
                let next = (ret_len as usize)
                    .saturating_add(4096)
                    .max(buf.len().saturating_mul(2))
                    .min(1024 * 1024);
                if next == buf.len() {
                    break;
                }
                buf.resize(next, 0);
                continue;
            }
            break;
        }
        if !ok || buf.len() < size_of::<usize>() {
            return;
        }
        let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
            ret_len as usize
        } else {
            buf.len()
        };
        let num_types = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
        let ptr_align = size_of::<usize>();
        let base_addr = buf.as_ptr() as usize;
        let mut off = ptr_align;
        let mut discovered = Vec::with_capacity(num_types.min(128));

        for _ in 0..num_types.min(512) {
            if off.saturating_add(size_of::<ObjectTypeInformation>()) > valid_len {
                break;
            }
            // SAFETY: Bounds verified above (`off + size_of::<ObjectTypeInformation>() <= valid_len`).
            let info = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<ObjectTypeInformation>())
            };
            let name = decode_unicode_string_in_buf(&info.type_name, &buf[..valid_len]);
            if !name.is_empty() && info.type_index != 0 {
                discovered.push((u16::from(info.type_index), name));
            }
            let entry_end = off + size_of::<ObjectTypeInformation>();
            let buf_addr = info.type_name.buffer as usize;
            let str_end_off = if buf_addr >= base_addr && buf_addr <= base_addr + valid_len {
                (buf_addr - base_addr).saturating_add(usize::from(info.type_name.maximum_length))
            } else {
                entry_end.saturating_add(usize::from(info.type_name.maximum_length))
            };
            let next = str_end_off.max(entry_end).saturating_add(ptr_align - 1) & !(ptr_align - 1);
            if next <= off || next > valid_len {
                break;
            }
            off = next;
        }

        if !discovered.is_empty() {
            let mut guard = type_index_cache().write();
            for (idx, name) in discovered {
                guard.entry(idx).or_insert(name);
            }
        }
    });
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

struct NameQueryRequest {
    handle: OwnedHandle,
    reply: Sender<Option<String>>,
}

enum NameQueryOutcome {
    Resolved(Option<String>),
    TimedOut,
    WorkerExhausted,
}

const WORKER_ACTIVE: u8 = 0;
const WORKER_ABANDONED: u8 = 1;
const WORKER_EXITED: u8 = 2;

/// Reusable lazy timeout-isolated worker thread that runs `NtQueryObject(ObjectNameInformation)`
/// off the caller thread and cancels synchronous IRPs via `CancelSynchronousIo` on timeout.
struct ObjectNameWorker {
    tx: Option<Sender<NameQueryRequest>>,
    thread_handle: Option<OwnedHandle>,
    worker_state: Option<Arc<AtomicU8>>,
    live_stuck: Arc<AtomicUsize>,
    max_abandoned: usize,
    global_stuck: &'static AtomicUsize,
    max_global_abandoned: usize,
}

impl ObjectNameWorker {
    fn new_lazy_main(max_abandoned: usize) -> Self {
        Self {
            tx: None,
            thread_handle: None,
            worker_state: None,
            live_stuck: Arc::new(AtomicUsize::new(0)),
            max_abandoned,
            global_stuck: &GLOBAL_STUCK_MAIN_WORKERS,
            max_global_abandoned: MAX_GLOBAL_ABANDONED_MAIN_WORKERS,
        }
    }

    fn new_lazy_pipe(max_abandoned: usize) -> Self {
        Self {
            tx: None,
            thread_handle: None,
            worker_state: None,
            live_stuck: Arc::new(AtomicUsize::new(0)),
            max_abandoned,
            global_stuck: &GLOBAL_STUCK_PIPE_WORKERS,
            max_global_abandoned: MAX_GLOBAL_ABANDONED_PIPE_WORKERS,
        }
    }

    fn spawn_fresh(&mut self) {
        let (tx, rx) = bounded::<NameQueryRequest>(1);
        let (ready_tx, ready_rx) = bounded::<Option<OwnedHandle>>(1);
        let state = Arc::new(AtomicU8::new(WORKER_ACTIVE));
        let state_worker = Arc::clone(&state);
        let live_stuck_worker = Arc::clone(&self.live_stuck);
        let global_stuck_worker = self.global_stuck;

        let spawned = thread::Builder::new()
            .name("rustmgr-ntobj-query".to_string())
            .spawn(move || {
                struct ExitGuard {
                    state: Arc<AtomicU8>,
                    live_stuck: Arc<AtomicUsize>,
                    global_stuck: &'static AtomicUsize,
                }
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        if self.state.swap(WORKER_EXITED, Ordering::AcqRel) == WORKER_ABANDONED {
                            self.live_stuck.fetch_sub(1, Ordering::AcqRel);
                            self.global_stuck.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
                let _exit_guard = ExitGuard {
                    state: state_worker,
                    live_stuck: live_stuck_worker,
                    global_stuck: global_stuck_worker,
                };

                let real_thread = duplicate_current_thread_handle();
                let _ = ready_tx.send(real_thread);

                let mut buf = vec![0u8; 4096];
                while let Ok(req) = rx.recv() {
                    let name = query_object_name_raw(req.handle.raw(), &mut buf);
                    // Drop handle inside worker ONLY after `NtQueryObject` returns.
                    drop(req.handle);
                    let _ = req.reply.send(name);
                }
            });

        if spawned.is_ok() {
            self.thread_handle = ready_rx
                .recv_timeout(Duration::from_millis(250))
                .ok()
                .flatten();
            self.tx = Some(tx);
            self.worker_state = Some(state);
        } else {
            self.tx = None;
            self.thread_handle = None;
            self.worker_state = None;
        }
    }

    /// Queries `ObjectNameInformation` taking ownership of `handle` so a timed-out handle is
    /// never closed out from under a blocked kernel call.
    fn query_name(&mut self, handle: OwnedHandle, timeout: Duration) -> NameQueryOutcome {
        if self.live_stuck.load(Ordering::Acquire) >= self.max_abandoned
            || self.global_stuck.load(Ordering::Acquire) >= self.max_global_abandoned
        {
            return NameQueryOutcome::WorkerExhausted;
        }
        if self.tx.is_none() {
            self.spawn_fresh();
        }
        let Some(tx) = self.tx.as_ref() else {
            return NameQueryOutcome::WorkerExhausted;
        };

        let (reply_tx, reply_rx) = bounded::<Option<String>>(1);
        if tx
            .send(NameQueryRequest {
                handle,
                reply: reply_tx,
            })
            .is_err()
        {
            self.tx = None;
            self.thread_handle = None;
            self.worker_state = None;
            return NameQueryOutcome::WorkerExhausted;
        }

        match reply_rx.recv_timeout(timeout) {
            Ok(name) => NameQueryOutcome::Resolved(name),
            Err(_) => {
                // Attempt to cancel the blocking synchronous IRP on the worker thread.
                if let Some(th) = &self.thread_handle {
                    // SAFETY: `th` is a valid real thread handle duplicated from the worker thread.
                    unsafe {
                        CancelSynchronousIo(th.raw());
                    }
                }
                // Give the worker a brief window to unwind cleanly after cancellation.
                if let Ok(name) = reply_rx.recv_timeout(CANCEL_GRACE_TIMEOUT) {
                    // Worker recovered cleanly — keep reusing it!
                    return match name {
                        Some(n) => NameQueryOutcome::Resolved(Some(n)),
                        None => NameQueryOutcome::TimedOut,
                    };
                }

                // Uncancellable driver hang: mark this worker abandoned (atomic transition avoids
                // double-counting if it unwinds later) and drop its channel so it exits on unwind.
                if let Some(state) = self.worker_state.take()
                    && state
                        .compare_exchange(
                            WORKER_ACTIVE,
                            WORKER_ABANDONED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                {
                    self.live_stuck.fetch_add(1, Ordering::AcqRel);
                    self.global_stuck.fetch_add(1, Ordering::AcqRel);
                }
                self.tx = None;
                self.thread_handle = None;
                NameQueryOutcome::TimedOut
            }
        }
    }
}

fn duplicate_current_thread_handle() -> Option<OwnedHandle> {
    let mut raw: HANDLE = null_mut();
    // SAFETY: Duplicates the current thread pseudo-handle into a real thread handle valid across threads.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut raw,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok != 0 { OwnedHandle::new(raw) } else { None }
}

/// Enumerates open handles for `pid` using `NtQuerySystemInformation(SystemExtendedHandleInformation)`
/// with hang-proof bounded timeouts on `NtQueryObject(ObjectNameInformation)`.
pub fn enumerate_process_handles(pid: u32) -> Result<HandleScanResult> {
    ensure_type_index_cache_populated();
    let entries = query_system_handles()?;
    let pid_usize = pid as usize;
    let mut pid_entries: Vec<SystemHandleTableEntryInfoEx> = entries
        .into_iter()
        .filter(|e| e.unique_process_id == pid_usize)
        .collect();
    let total_handles = pid_entries.len();

    if total_handles == 0 {
        return Ok(HandleScanResult::default());
    }

    // Prioritize high-value object types (`File`, `Key`, named IPC/sync objects) BEFORE applying
    // `MAX_DISPLAY_HANDLES` or `PROCESS_HANDLE_SCAN_BUDGET`, so processes holding >1,500 handles
    // never truncate away recently opened `File` or `Key` handles.
    {
        let cache = type_index_cache().read();
        let entry_priority = |type_idx: u16| -> u8 {
            match cache.get(&type_idx).map(String::as_str) {
                Some("File") => 0,
                Some("Key") => 1,
                Some(
                    "Section" | "Mutant" | "Event" | "Semaphore" | "Directory" | "SymbolicLink"
                    | "ALPC Port" | "Job" | "Desktop" | "WindowStation" | "Process" | "Thread",
                ) => 2,
                _ => 3,
            }
        };
        pid_entries.sort_unstable_by(|a, b| {
            entry_priority(a.object_type_index)
                .cmp(&entry_priority(b.object_type_index))
                .then_with(|| a.handle_value.cmp(&b.handle_value))
        });
    }

    // Open target process with `PROCESS_DUP_HANDLE` so we can duplicate & inspect objects.
    // SAFETY: Standard Win32 `OpenProcess` request for handle duplication.
    let raw_proc = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) };
    let proc_handle = OwnedHandle::new(raw_proc);
    let access_denied = proc_handle.is_none();

    let dos_mapper = DosDeviceMapper::capture();
    // Lazy workers: zero threads spawned when `access_denied == true`, and a separate pipe worker
    // guarantees hung synchronous named pipes can never starve disk/registry/sync handle names.
    let mut main_worker = ObjectNameWorker::new_lazy_main(MAX_ABANDONED_WORKERS);
    let mut pipe_worker = ObjectNameWorker::new_lazy_pipe(MAX_ABANDONED_PIPE_WORKERS);
    let mut timed_out_objects: FxHashSet<usize> = FxHashSet::default();
    let mut scratch_buf = vec![0u8; 4096];
    let started = Instant::now();

    let mut handles = Vec::with_capacity(total_handles.min(MAX_DISPLAY_HANDLES));
    let mut timed_out_count = 0usize;
    let mut truncated = false;

    for (idx, entry) in pid_entries.into_iter().enumerate() {
        if idx >= MAX_DISPLAY_HANDLES {
            truncated = true;
            break;
        }
        if !access_denied && started.elapsed() >= PROCESS_HANDLE_SCAN_BUDGET {
            truncated = true;
            break;
        }

        let mut object_type = cached_type_name(entry.object_type_index);
        let mut name: Option<String> = None;
        let mut timed_out = false;

        if let Some(ref src_proc) = proc_handle
            && let Some(dup) = duplicate_from_process(src_proc.raw(), entry.handle_value)
        {
            if object_type.is_none()
                && let Some(resolved_type) = query_object_type_name(dup.raw(), &mut scratch_buf)
            {
                cache_type_name(entry.object_type_index, resolved_type.clone());
                object_type = Some(resolved_type);
            }

            let type_str = object_type.as_deref().unwrap_or("");
            if type_str == "Process" {
                // SAFETY: `dup` is a valid duplicated process handle.
                let target_pid = unsafe { GetProcessId(dup.raw()) };
                if target_pid != 0 {
                    name = Some(format!("PID {target_pid}"));
                }
            } else if type_str == "Thread" {
                // SAFETY: `dup` is a valid duplicated thread handle.
                let target_tid = unsafe { GetThreadId(dup.raw()) };
                if target_tid != 0 {
                    name = Some(format!("TID {target_tid}"));
                }
            } else if matches!(
                type_str,
                "File"
                    | "Key"
                    | "Mutant"
                    | "Event"
                    | "Section"
                    | "Semaphore"
                    | "Directory"
                    | "SymbolicLink"
                    | "ALPC Port"
                    | "Job"
                    | "Desktop"
                    | "WindowStation"
            ) {
                if entry.object != 0 && timed_out_objects.contains(&entry.object) {
                    timed_out = true;
                    timed_out_count += 1;
                } else {
                    // `GetFileType` queries `FileFsDeviceInformation` directly from the device
                    // object without acquiring `FileObject->Lock` (verified safe on blocking sync
                    // named pipes). Routing pipes to `pipe_worker` keeps disk/registry/sync queries
                    // completely isolated from uncancellable pipe hangs.
                    let is_pipe =
                        type_str == "File" && unsafe { GetFileType(dup.raw()) } == FILE_TYPE_PIPE;
                    let worker = if is_pipe {
                        &mut pipe_worker
                    } else {
                        &mut main_worker
                    };
                    // CRITICAL: Always isolate `NtQueryObject(ObjectNameInformation)` on the timeout
                    // worker — concurrent handle-slot reuse between snapshot and `DuplicateHandle`
                    // can turn any cached slot into a blocking synchronous named pipe.
                    match worker.query_name(dup, FILE_NAME_QUERY_TIMEOUT) {
                        NameQueryOutcome::Resolved(raw_name) => {
                            name = raw_name.map(|n| dos_mapper.nt_to_dos(&n));
                        }
                        NameQueryOutcome::TimedOut | NameQueryOutcome::WorkerExhausted => {
                            if entry.object != 0 {
                                timed_out_objects.insert(entry.object);
                            }
                            timed_out = true;
                            timed_out_count += 1;
                        }
                    }
                }
            }
        }

        let type_label =
            object_type.unwrap_or_else(|| format!("Type #{}", entry.object_type_index));
        handles.push(HandleInfo {
            handle_value: entry.handle_value as u64,
            object_type_index: entry.object_type_index,
            object_type: type_label,
            granted_access: entry.granted_access,
            name,
            timed_out,
        });
    }

    handles.sort_by(|a, b| {
        handle_sort_rank(a)
            .cmp(&handle_sort_rank(b))
            .then_with(|| a.object_type.cmp(&b.object_type))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.handle_value.cmp(&b.handle_value))
    });

    Ok(HandleScanResult {
        handles,
        total_handles,
        access_denied,
        timed_out_count,
        truncated,
    })
}

fn handle_sort_rank(h: &HandleInfo) -> u8 {
    match (h.object_type.as_str(), h.name.is_some()) {
        ("File", true) => 0,
        ("Key", true) => 1,
        (_, true) => 2,
        ("File", false) => 3,
        _ => 4,
    }
}

/// Finds all running processes holding a lock or open handle on `path` (supports both files
/// and directories) using Windows Restart Manager combined with a hang-proof NT handle scan.
pub fn find_file_lockers(path: &Path) -> Result<Vec<FileLockerInfo>> {
    let cleaned_str = path
        .to_string_lossy()
        .trim()
        .trim_matches('"')
        .trim()
        .to_string();
    if cleaned_str.is_empty() {
        return Err(SysError::InvalidInput(
            "Enter a file or folder path to check".to_string(),
        ));
    }

    let raw_path = PathBuf::from(&cleaned_str);
    let cleaned_norm = normalize_path_for_match(&cleaned_str);
    let is_pipe_query = cleaned_norm.starts_with(r"\\.\pipe\");
    // Never call `std::fs::canonicalize` / `exists()` on a named pipe path — opening a live
    // synchronous named pipe can connect or block indefinitely.
    let (canonical, is_dir) = if is_pipe_query {
        (raw_path, false)
    } else {
        let canon = std::fs::canonicalize(&raw_path)
            .map(|p| strip_verbatim_prefix(&p))
            .unwrap_or(raw_path);
        let dir = canon.is_dir();
        (canon, dir)
    };

    // 1. Query Windows Restart Manager (fast, works without admin for regular files).
    let rm_hits = if !is_pipe_query && !is_dir && canonical.exists() {
        query_restart_manager_lockers(&canonical).unwrap_or_default()
    } else {
        Vec::new()
    };

    // 2. Run hang-proof NT handle scan across accessible processes (handles directories & non-RM locks).
    let handle_hits = scan_handles_for_path(&canonical, is_dir).unwrap_or_default();

    // 3. Merge by PID and enrich with live process names + exe paths.
    let proc_names = collect_pid_name_map().unwrap_or_default();
    let mut by_pid: FxHashMap<u32, FileLockerInfo> = FxHashMap::default();

    for (pid, app_name) in rm_hits {
        let process_name = proc_names
            .get(&pid)
            .cloned()
            .unwrap_or_else(|| format!("PID {pid}"));
        by_pid.insert(
            pid,
            FileLockerInfo {
                pid,
                process_name,
                app_name,
                exe_path: query_process_exe_path(pid),
                source: FileLockSource::RestartManager,
                matched_handles: Vec::new(),
            },
        );
    }

    for (pid, handle_val, resolved_path) in handle_hits {
        by_pid
            .entry(pid)
            .and_modify(|existing| {
                if existing.source == FileLockSource::RestartManager {
                    existing.source = FileLockSource::Both;
                }
                if !existing
                    .matched_handles
                    .iter()
                    .any(|(hv, _)| *hv == handle_val)
                {
                    existing
                        .matched_handles
                        .push((handle_val, resolved_path.clone()));
                }
            })
            .or_insert_with(|| FileLockerInfo {
                pid,
                process_name: proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("PID {pid}")),
                app_name: None,
                exe_path: query_process_exe_path(pid),
                source: FileLockSource::HandleScan,
                matched_handles: vec![(handle_val, resolved_path)],
            });
    }

    let mut out: Vec<FileLockerInfo> = by_pid.into_values().collect();
    out.sort_by(|a, b| {
        a.process_name
            .to_ascii_lowercase()
            .cmp(&b.process_name.to_ascii_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    Ok(out)
}

fn query_restart_manager_lockers(path: &Path) -> Result<Vec<(u32, Option<String>)>> {
    struct RmSessionGuard(u32);
    impl Drop for RmSessionGuard {
        fn drop(&mut self) {
            // SAFETY: Ends the Restart Manager session acquired via `RmStartSession`.
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    let mut session_handle = 0u32;
    let mut session_key = [0u16; (CCH_RM_SESSION_KEY as usize) + 1];
    // SAFETY: `session_key` has required capacity `CCH_RM_SESSION_KEY + 1`.
    let rc = unsafe { RmStartSession(&mut session_handle, 0, session_key.as_mut_ptr()) };
    if rc != NO_ERROR {
        return Err(SysError::from_win32(rc, "RmStartSession"));
    }
    let _session = RmSessionGuard(session_handle);

    let wide_path = to_wide_null(path);
    let files = [wide_path.as_ptr()];
    // SAFETY: `files` holds 1 valid NUL-terminated UTF-16 file path.
    let rc =
        unsafe { RmRegisterResources(session_handle, 1, files.as_ptr(), 0, null(), 0, null()) };
    if rc != NO_ERROR {
        return Err(SysError::from_win32(rc, "RmRegisterResources"));
    }

    let mut needed = 0u32;
    let mut count = 0u32;
    let mut reboot_reasons = 0u32;
    // SAFETY: Initial size query with null output buffer.
    let rc = unsafe {
        RmGetList(
            session_handle,
            &mut needed,
            &mut count,
            null_mut(),
            &mut reboot_reasons,
        )
    };
    if rc == NO_ERROR && needed == 0 {
        return Ok(Vec::new());
    }
    if rc != ERROR_MORE_DATA && rc != NO_ERROR {
        return Err(SysError::from_win32(rc, "RmGetList(size)"));
    }

    let mut infos = vec![RM_PROCESS_INFO::default(); (needed as usize).max(1) + 4];
    for _ in 0..4 {
        count = infos.len() as u32;
        // SAFETY: `infos` has capacity `count` elements.
        let rc = unsafe {
            RmGetList(
                session_handle,
                &mut needed,
                &mut count,
                infos.as_mut_ptr(),
                &mut reboot_reasons,
            )
        };
        if rc == NO_ERROR {
            infos.truncate(count as usize);
            let mut results = Vec::with_capacity(infos.len());
            for info in infos {
                let pid = info.Process.dwProcessId;
                if pid == 0 {
                    continue;
                }
                let app = from_wide_null(&info.strAppName);
                let app_opt = if app.is_empty() { None } else { Some(app) };
                results.push((pid, app_opt));
            }
            return Ok(results);
        }
        if rc == ERROR_MORE_DATA {
            infos.resize(
                (needed as usize).max(infos.len() * 2) + 4,
                RM_PROCESS_INFO::default(),
            );
            continue;
        }
        return Err(SysError::from_win32(rc, "RmGetList"));
    }

    Ok(Vec::new())
}

fn scan_handles_for_path(canonical: &Path, is_dir: bool) -> Result<Vec<(u32, u64, String)>> {
    ensure_type_index_cache_populated();
    let dos_mapper = DosDeviceMapper::capture();
    let target_dos_lower = normalize_path_for_match(&canonical.to_string_lossy());
    let target_dir_prefix = format!("{target_dos_lower}\\");
    let is_pipe_target = target_dos_lower.starts_with(r"\\.\pipe\")
        || target_dos_lower.starts_with(r"\device\namedpipe\");

    let entries = query_system_handles()?;
    let file_type_index = discover_file_type_index(&entries);

    let mut by_pid: FxHashMap<u32, Vec<SystemHandleTableEntryInfoEx>> = FxHashMap::default();
    for e in entries {
        let pid = e.unique_process_id as u32;
        if pid <= 4 {
            continue;
        }
        if let Some(fti) = file_type_index
            && e.object_type_index != fti
        {
            continue;
        }
        by_pid.entry(pid).or_default().push(e);
    }

    let mut worker = if is_pipe_target {
        ObjectNameWorker::new_lazy_pipe(MAX_ABANDONED_PIPE_WORKERS)
    } else {
        ObjectNameWorker::new_lazy_main(MAX_ABANDONED_WORKERS)
    };
    let mut bad_objects: FxHashSet<usize> = FxHashSet::default();
    let mut scratch_buf = vec![0u8; 4096];
    let started = Instant::now();
    let mut matches = Vec::new();

    'outer: for (pid, pid_handles) in by_pid {
        if started.elapsed() >= FILE_LOCK_HANDLE_SCAN_BUDGET {
            break;
        }
        // SAFETY: Open process for handle duplication; inaccessible processes are skipped cleanly.
        let raw_proc = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) };
        let Some(proc_handle) = OwnedHandle::new(raw_proc) else {
            continue;
        };

        for entry in pid_handles {
            if started.elapsed() >= FILE_LOCK_HANDLE_SCAN_BUDGET {
                break 'outer;
            }
            if entry.object != 0 && bad_objects.contains(&entry.object) {
                continue;
            }
            let Some(dup) = duplicate_from_process(proc_handle.raw(), entry.handle_value) else {
                continue;
            };

            // If we did not know `file_type_index` up front, filter strictly to `"File"` objects.
            if file_type_index.is_none() {
                let ty = cached_type_name(entry.object_type_index).or_else(|| {
                    let t = query_object_type_name(dup.raw(), &mut scratch_buf)?;
                    cache_type_name(entry.object_type_index, t.clone());
                    Some(t)
                });
                if ty.as_deref() != Some("File") {
                    continue;
                }
            }

            // CRITICAL: Skip non-matching `File` handles (named pipes, consoles, AFD sockets, CNG)
            // before calling `NtQueryObject(ObjectNameInformation)`! On a real Windows desktop
            // there are 1,000+ named pipes; without this filter, 6 blocking synchronous named
            // pipes exhaust `MAX_ABANDONED_WORKERS` in ~300ms and silently blind the rest of the
            // system-wide handle scan. `GetFileType` queries `FileFsDeviceInformation` directly
            // without acquiring `FileObject->Lock` and never hangs on synchronous named pipes.
            let expected_file_type = if is_pipe_target {
                FILE_TYPE_PIPE
            } else {
                FILE_TYPE_DISK
            };
            // SAFETY: `dup` is a valid duplicated `File` handle.
            if unsafe { GetFileType(dup.raw()) } != expected_file_type {
                continue;
            }

            match worker.query_name(dup, FILE_NAME_QUERY_TIMEOUT) {
                NameQueryOutcome::Resolved(Some(nt_name)) => {
                    let dos_path = dos_mapper.nt_to_dos(&nt_name);
                    let norm = normalize_path_for_match(&dos_path);
                    let matched = if is_dir {
                        norm == target_dos_lower || norm.starts_with(&target_dir_prefix)
                    } else {
                        norm == target_dos_lower
                    };
                    if matched {
                        matches.push((pid, entry.handle_value as u64, dos_path));
                    }
                }
                NameQueryOutcome::Resolved(None) => {}
                NameQueryOutcome::TimedOut => {
                    if entry.object != 0 {
                        bad_objects.insert(entry.object);
                    }
                }
                NameQueryOutcome::WorkerExhausted => break 'outer,
            }
        }
    }

    Ok(matches)
}

/// Discovers the boot-session kernel `object_type_index` for `"File"` handles by opening our
/// own executable briefly (or reading from the global type cache) so system-wide file scans
/// skip 90%+ non-File handles without ever duplicating them.
fn discover_file_type_index(entries: &[SystemHandleTableEntryInfoEx]) -> Option<u16> {
    {
        let cache = type_index_cache().read();
        if let Some((&idx, _)) = cache.iter().find(|(_, v)| v.as_str() == "File") {
            return Some(idx);
        }
    }

    // Open a benign read-only File handle inside our own process and match its handle value.
    let probe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::File::open(p).ok());
    if let Some(file) = probe {
        use std::os::windows::io::AsRawHandle as _;
        let my_pid = std::process::id() as usize;
        let raw_val = file.as_raw_handle() as usize;
        // Re-query briefly or scan passed snapshot? The handle was opened after `entries` was captured,
        // so instead query `ObjectTypeInformation` directly on `file` — Windows puts `type_index`
        // right inside `ObjectTypeInformation::type_index` on Windows 8.1/10/11!
        let mut buf = vec![0u8; 2048];
        if let Some((type_name, type_idx)) =
            query_object_type_info_with_index(raw_val as HANDLE, &mut buf)
            && type_name == "File"
            && type_idx != 0
        {
            cache_type_name(u16::from(type_idx), type_name);
            drop(file);
            return Some(u16::from(type_idx));
        }
        drop(file);
        let _ = my_pid;
    }

    // Fallback: inspect one handle per distinct type index belonging to our own process.
    let my_pid = std::process::id() as usize;
    let mut buf = vec![0u8; 2048];
    let mut seen = rustc_hash::FxHashSet::default();
    for e in entries {
        if e.unique_process_id != my_pid || !seen.insert(e.object_type_index) {
            continue;
        }
        // SAFETY: Querying our own process's handle type index is read-only metadata.
        if let Some(ty) = query_object_type_name(e.handle_value as HANDLE, &mut buf) {
            cache_type_name(e.object_type_index, ty.clone());
            if ty == "File" {
                return Some(e.object_type_index);
            }
        }
    }
    None
}

fn normalize_path_for_match(path: &str) -> String {
    let normalized_slashes = path.trim().replace('/', "\\");
    // NTFS paths are Unicode case-insensitive (not ASCII-only), so use `.to_lowercase()`
    // to match Cyrillic / non-ASCII filenames and directory names accurately.
    let lower = normalized_slashes.to_lowercase();
    let stripped = if let Some(rest) = lower.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = lower.strip_prefix(r"\??\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = lower.strip_prefix(r"\\?\") {
        rest.to_string()
    } else if let Some(rest) = lower.strip_prefix(r"\??\") {
        rest.to_string()
    } else if let Some(rest) = lower.strip_prefix(r"\device\namedpipe\") {
        format!(r"\\.\pipe\{rest}")
    } else {
        lower
    };
    stripped.trim_end_matches('\\').to_string()
}

fn cached_type_name(idx: u16) -> Option<String> {
    type_index_cache().read().get(&idx).cloned()
}

fn cache_type_name(idx: u16, name: String) {
    type_index_cache().write().insert(idx, name);
}

fn duplicate_from_process(src_proc: HANDLE, handle_value: usize) -> Option<OwnedHandle> {
    let mut dup: HANDLE = null_mut();
    // SAFETY: `src_proc` has `PROCESS_DUP_HANDLE`; duplicating into current process with read/query rights.
    let ok = unsafe {
        DuplicateHandle(
            src_proc,
            handle_value as HANDLE,
            GetCurrentProcess(),
            &mut dup,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok != 0 { OwnedHandle::new(dup) } else { None }
}

fn query_system_handles() -> Result<Vec<SystemHandleTableEntryInfoEx>> {
    let api = ntapi()?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];

    for _ in 0..10 {
        let mut ret_len = 0u32;
        // SAFETY: `buf` is valid writable memory of `buf.len()` bytes.
        let status = unsafe {
            (api.NtQuerySystemInformation)(
                SYSTEM_EXTENDED_HANDLE_INFORMATION_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if nt_success(status) {
            if buf.len() < size_of::<SystemHandleInformationExHeader>() {
                return Ok(Vec::new());
            }
            // SAFETY: Header size checked above.
            let header = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().cast::<SystemHandleInformationExHeader>())
            };
            let start = size_of::<SystemHandleInformationExHeader>();
            let stride = size_of::<SystemHandleTableEntryInfoEx>();
            let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
                ret_len as usize
            } else {
                buf.len()
            };
            let max_entries = valid_len.saturating_sub(start) / stride;
            let count = header.number_of_handles.min(max_entries);

            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                // SAFETY: `start + i * stride + stride <= valid_len <= buf.len()`.
                let entry = unsafe {
                    std::ptr::read_unaligned(
                        buf.as_ptr()
                            .add(start + i * stride)
                            .cast::<SystemHandleTableEntryInfoEx>(),
                    )
                };
                out.push(entry);
            }
            return Ok(out);
        }

        if status == STATUS_INFO_LENGTH_MISMATCH {
            let next_len = (ret_len as usize)
                .saturating_add(2 * 1024 * 1024)
                .max(buf.len().saturating_mul(2))
                .min(128 * 1024 * 1024);
            if next_len == buf.len() {
                break;
            }
            buf.resize(next_len, 0);
            continue;
        }

        return Err(SysError::from_ntstatus(
            status,
            "NtQuerySystemInformation(SystemExtendedHandleInformation)",
        ));
    }

    Err(SysError::NtStatus {
        status: STATUS_INFO_LENGTH_MISMATCH,
        context: "SystemExtendedHandleInformation buffer exhausted".to_string(),
    })
}

fn query_object_type_name(handle: HANDLE, buf: &mut Vec<u8>) -> Option<String> {
    query_object_type_info_with_index(handle, buf).map(|(name, _)| name)
}

fn query_object_type_info_with_index(handle: HANDLE, buf: &mut Vec<u8>) -> Option<(String, u8)> {
    let api = ntapi().ok()?;
    if buf.len() < 1024 {
        buf.resize(1024, 0);
    }
    let mut ret_len = 0u32;
    // SAFETY: `ObjectTypeInformation` reads kernel object type metadata without dispatching file IRPs.
    let status = unsafe {
        (api.NtQueryObject)(
            handle,
            OBJECT_TYPE_INFORMATION_CLASS,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) || buf.len() < size_of::<ObjectTypeInformation>() {
        return None;
    }
    let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
        ret_len as usize
    } else {
        buf.len()
    };
    // SAFETY: `buf` begins with a kernel-populated `ObjectTypeInformation`.
    let info = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<ObjectTypeInformation>()) };
    let name = decode_unicode_string_in_buf(&info.type_name, &buf[..valid_len]);
    if name.is_empty() {
        None
    } else {
        Some((name, info.type_index))
    }
}

fn query_object_name_raw(handle: HANDLE, buf: &mut Vec<u8>) -> Option<String> {
    let api = ntapi().ok()?;
    if buf.len() < 2048 {
        buf.resize(2048, 0);
    }
    let mut ret_len = 0u32;
    // SAFETY: `buf` is valid writable memory of `buf.len()` bytes.
    let mut status = unsafe {
        (api.NtQueryObject)(
            handle,
            OBJECT_NAME_INFORMATION_CLASS,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) && ret_len > buf.len() as u32 && (ret_len as usize) <= 65_536 {
        buf.resize(ret_len as usize + 64, 0);
        // SAFETY: Resized `buf` matches kernel-requested `ret_len`.
        status = unsafe {
            (api.NtQueryObject)(
                handle,
                OBJECT_NAME_INFORMATION_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
    }
    if !nt_success(status) || buf.len() < size_of::<ObjectNameInformation>() {
        return None;
    }
    let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
        ret_len as usize
    } else {
        buf.len()
    };
    // SAFETY: `buf` begins with `ObjectNameInformation`.
    let oni = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<ObjectNameInformation>()) };
    let name = decode_unicode_string_in_buf(&oni.name, &buf[..valid_len]);
    if name.is_empty() { None } else { Some(name) }
}

fn collect_pid_name_map() -> Result<FxHashMap<u32, String>> {
    let mut buffer = vec![0u8; 512 * 1024];
    let used_len = query_system_process_buffer(&mut buffer)?;
    let mut map = FxHashMap::default();
    let mut offset = 0usize;
    while offset + size_of::<SystemProcessInformation>() <= used_len {
        // SAFETY: Bounds checked above.
        let spi = unsafe {
            std::ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(offset)
                    .cast::<SystemProcessInformation>(),
            )
        };
        let pid = spi.unique_process_id as u32;
        let name = if pid == 0 {
            "System Idle Process".to_string()
        } else {
            decode_unicode_string_in_buf(&spi.image_name, &buffer[..used_len])
        };
        if !name.is_empty() {
            map.insert(pid, name);
        }
        if spi.next_entry_offset == 0 {
            break;
        }
        let next = offset.saturating_add(spi.next_entry_offset as usize);
        if next <= offset || next >= used_len {
            break;
        }
        offset = next;
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write as _;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    #[test]
    fn enumerates_own_process_handles_including_open_temp_file() {
        let tmp = std::env::temp_dir().join(format!(
            "rustmgr_handle_enum_test_{}.tmp",
            std::process::id()
        ));
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .expect("create temp test file");
        let _ = writeln!(f, "rustmgr handle test");

        let result = enumerate_process_handles(std::process::id()).expect("enumerate own handles");
        assert!(result.total_handles > 0);
        assert!(!result.access_denied);
        assert!(!result.handles.is_empty());

        let expected_name = tmp
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        let found = result.handles.iter().any(|h| {
            h.object_type == "File"
                && h.name
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&expected_name))
        });
        assert!(
            found,
            "expected to find open temp file '{expected_name}' in own handles"
        );

        drop(f);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn who_locks_file_detects_current_process_holding_open_file() {
        let tmp = std::env::temp_dir().join(format!(
            "rustmgr_lock_finder_test_{}.txt",
            std::process::id()
        ));
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .expect("open lock test file");
        let _ = writeln!(f, "locked content");

        let lockers = find_file_lockers(&tmp).expect("find_file_lockers must succeed");
        let my_pid = std::process::id();
        let self_locker = lockers.iter().find(|l| l.pid == my_pid).unwrap_or_else(|| {
            panic!(
                "expected current PID {my_pid} in lockers for {}, got {lockers:?}",
                tmp.display()
            )
        });
        assert!(
            !self_locker.matched_handles.is_empty(),
            "NT handle scan must find matching open file handle across live desktop, got {self_locker:?}"
        );

        drop(f);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn who_locks_file_detects_cyrillic_quoted_file_and_case_insensitive_directory() {
        let dir = std::env::temp_dir().join(format!("rustmgr_Папка_Тест_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create Cyrillic temp dir");
        let file_path = dir.join("Документ_Тест.txt");
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&file_path)
            .expect("open Cyrillic file");
        let _ = writeln!(f, "кириллица");

        let my_pid = std::process::id();
        let quoted = PathBuf::from(format!("\"{}\"", file_path.display()));
        let file_lockers = find_file_lockers(&quoted).expect("quoted Cyrillic file lock scan");
        let dir_lockers = find_file_lockers(&dir).expect("Cyrillic directory lock scan");
        let upper_dir =
            std::env::temp_dir().join(format!("rustmgr_ПАПКА_ТЕСТ_{}", std::process::id()));
        let upper_dir_lockers =
            find_file_lockers(&upper_dir).expect("mixed-case Cyrillic directory lock scan");

        drop(f);
        let _ = std::fs::remove_file(&file_path);
        let _ = std::fs::remove_dir(&dir);

        assert!(
            file_lockers
                .iter()
                .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
            "must detect quoted Cyrillic file lock via handle scan, got {file_lockers:?}"
        );
        assert!(
            dir_lockers
                .iter()
                .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
            "must detect Cyrillic directory lock via open child file, got {dir_lockers:?}"
        );
        assert!(
            upper_dir_lockers
                .iter()
                .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
            "must match Cyrillic directory case-insensitively on NTFS, got {upper_dir_lockers:?}"
        );
    }

    #[test]
    fn resolves_kernel_object_type_names_without_fallback_for_protected_processes() {
        ensure_type_index_cache_populated();
        let cache = type_index_cache().read();
        assert!(
            cache.values().any(|v| v == "File") && cache.values().any(|v| v == "Key"),
            "ObjectTypesInformation must populate File and Key kernel type names"
        );
        drop(cache);

        let sys_scan = enumerate_process_handles(4).expect("PID 4 handle scan");
        assert!(
            !sys_scan
                .handles
                .iter()
                .any(|h| h.object_type.starts_with("Type #")),
            "protected kernel handles must resolve real type names instead of 'Type #N'"
        );
    }

    #[test]
    fn handle_enumeration_never_hangs_on_blocking_synchronous_named_pipe() {
        let pipe_name = format!(
            r"\\.\pipe\rustmgr_sync_pipe_hang_test_{}",
            std::process::id()
        );
        let wide_pipe = to_wide_null(&pipe_name);

        // Create a synchronous (non-overlapped!) named pipe server.
        let server_raw = unsafe {
            CreateNamedPipeW(
                wide_pipe.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_WAIT,
                2,
                512,
                512,
                0,
                null(),
            )
        };
        let server = OwnedHandle::new(server_raw).expect("CreateNamedPipeW");

        // Connect a synchronous client and start a blocking ReadFile on the server so the
        // pipe's synchronous file lock is held in kernel mode (classic NtQueryObject hang trigger!).
        let client_name = wide_pipe.clone();
        let client_handle = OwnedHandle::new(unsafe {
            CreateFileW(
                client_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        })
        .expect("connect pipe client");

        let server_raw_num = server.raw() as usize;
        let reader_thread = thread::spawn(move || {
            let h = server_raw_num as HANDLE;
            let _ = unsafe { ConnectNamedPipe(h, null_mut()) };
            let mut buf = [0u8; 16];
            let mut read = 0u32;
            // Blocks synchronously until client writes a byte!
            unsafe {
                ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut read, null_mut());
            }
        });
        thread::sleep(Duration::from_millis(50));

        // Enumerate own handles while the synchronous pipe ReadFile is blocked!
        let start = Instant::now();
        let scan = enumerate_process_handles(std::process::id())
            .expect("handle scan must not hang on synchronous pipe");
        let elapsed = start.elapsed();

        // Unblock the reader thread cleanly by writing 1 byte from the client.
        let byte = [42u8; 1];
        let mut written = 0u32;
        unsafe {
            WriteFile(
                client_handle.raw(),
                byte.as_ptr(),
                1,
                &mut written,
                null_mut(),
            );
        }
        let _ = reader_thread.join();
        drop(client_handle);
        drop(server);

        assert!(
            elapsed < Duration::from_secs(3),
            "handle scan took too long ({elapsed:?}); suspected hang!"
        );
        assert!(scan.total_handles > 0);
    }

    #[test]
    fn decode_unicode_string_in_buf_rejects_out_of_bounds_pointers() {
        let mut buf = [0u8; 16];
        let ok_wide: [u16; 4] = [b'F' as u16, b'i' as u16, b'l' as u16, b'e' as u16];
        for (i, ch) in ok_wide.iter().enumerate() {
            buf[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
        }
        let valid = UnicodeString {
            length: 8,
            maximum_length: 8,
            buffer: buf.as_mut_ptr().cast::<u16>(),
        };
        assert_eq!(decode_unicode_string_in_buf(&valid, &buf), "File");

        // Length extends past buffer end -> safely rejected.
        let too_long = UnicodeString {
            length: 32,
            maximum_length: 32,
            buffer: buf.as_mut_ptr().cast::<u16>(),
        };
        assert_eq!(decode_unicode_string_in_buf(&too_long, &buf), "");

        // Pointer before buffer start -> safely rejected.
        let low_ptr = UnicodeString {
            length: 4,
            maximum_length: 4,
            buffer: 0x10usize as *mut u16,
        };
        assert_eq!(decode_unicode_string_in_buf(&low_ptr, &buf), "");
    }

    #[test]
    fn enumerate_process_handles_prioritizes_files_past_display_cap() {
        use windows_sys::Win32::System::Threading::CreateEventW;

        // Allocate > MAX_DISPLAY_HANDLES (1,500) Event handles BEFORE opening the temp file so
        // the file receives a high handle value past the 1,500th slot in the process handle table.
        let mut events = Vec::with_capacity(MAX_DISPLAY_HANDLES + 64);
        for _ in 0..(MAX_DISPLAY_HANDLES + 64) {
            let raw = unsafe { CreateEventW(null(), 0, 0, null()) };
            if let Some(h) = OwnedHandle::new(raw) {
                events.push(h);
            }
        }
        assert!(events.len() > MAX_DISPLAY_HANDLES);

        let tmp = std::env::temp_dir().join(format!(
            "rustmgr_high_handle_slot_test_{}.tmp",
            std::process::id()
        ));
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .expect("open temp file at high handle slot");

        let scan = enumerate_process_handles(std::process::id()).expect("enumerate own handles");
        drop(f);
        drop(events);
        let _ = std::fs::remove_file(&tmp);

        assert!(scan.total_handles > MAX_DISPLAY_HANDLES);
        assert!(scan.truncated);
        let expected = tmp
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        assert!(
            scan.handles.iter().any(|h| {
                h.object_type == "File"
                    && h.name
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(&expected))
            }),
            "File handle opened past MAX_DISPLAY_HANDLES slot must still be prioritized and returned"
        );
    }

    #[test]
    fn who_locks_file_detects_exclusive_lock_and_named_pipe() {
        use std::os::windows::fs::OpenOptionsExt as _;

        // 1. Exclusive lock (`FILE_SHARE_NONE` = share_mode(0))
        let excl_path = std::env::temp_dir().join(format!(
            "rustmgr_exclusive_lock_test_{}.bin",
            std::process::id()
        ));
        let excl_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(&excl_path)
            .expect("open file exclusively with FILE_SHARE_NONE");

        let my_pid = std::process::id();
        let excl_lockers = find_file_lockers(&excl_path).expect("scan exclusively locked file");
        drop(excl_file);
        let _ = std::fs::remove_file(&excl_path);

        assert!(
            excl_lockers
                .iter()
                .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
            "must detect exclusively locked file (FILE_SHARE_NONE), got {excl_lockers:?}"
        );

        // 2. Named pipe path normalization (`\\.\pipe\...` <-> `\Device\NamedPipe\...`)
        //    and per-process handle enumeration showing clean Win32 pipe names without hanging.
        let pipe_suffix = format!("rustmgr_pipe_lock_finder_test_{}", std::process::id());
        let dos_pipe = format!(r"\\.\pipe\{pipe_suffix}");
        let nt_pipe = format!(r"\Device\NamedPipe\{pipe_suffix}");
        assert_eq!(
            normalize_path_for_match(&dos_pipe),
            normalize_path_for_match(&nt_pipe)
        );
        assert_eq!(
            normalize_path_for_match(r"\??\UNC\FileServer\Share\Кириллица.txt"),
            r"\\fileserver\share\кириллица.txt"
        );

        let wide_pipe = to_wide_null(&dos_pipe);
        let server_raw = unsafe {
            CreateNamedPipeW(
                wide_pipe.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_WAIT,
                1,
                256,
                256,
                0,
                null(),
            )
        };
        let server = OwnedHandle::new(server_raw).expect("CreateNamedPipeW");
        let own_handles =
            enumerate_process_handles(my_pid).expect("enumerate own handles with live pipe");
        let pipe_scan_start = Instant::now();
        let _ = find_file_lockers(Path::new(&dos_pipe)).expect("named-pipe lock scan must not err");
        let pipe_elapsed = pipe_scan_start.elapsed();
        drop(server);

        assert!(
            pipe_elapsed < Duration::from_secs(4),
            "named-pipe lock scan exceeded budget ({pipe_elapsed:?})"
        );
        assert!(
            own_handles.handles.iter().any(|h| {
                h.object_type == "File"
                    && h.name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(&dos_pipe))
            }),
            "own process handles must expose live named pipe translated to '{dos_pipe}'"
        );
    }
}
