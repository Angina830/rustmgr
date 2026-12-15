use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::time::Instant;

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, GetThreadId, OpenProcess, PROCESS_DUP_HANDLE,
};

use crate::error::{Result, STATUS_INFO_LENGTH_MISMATCH, SysError};
use crate::process::collector::query_system_process_buffer;
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    OBJECT_TYPES_INFORMATION_CLASS, ObjectTypeInformation,
    SYSTEM_EXTENDED_HANDLE_INFORMATION_CLASS, SystemHandleInformationExHeader,
    SystemHandleTableEntryInfoEx, SystemProcessInformation, nt_success, ntapi,
};
use crate::win32::strings::DosDeviceMapper;

use super::object_name::*;
use super::*;

/// Populates [`type_index_cache`] once per process via unprivileged
/// `NtQueryObject(NULL, ObjectTypesInformation)` so even protected processes (e.g. `MsMpEng.exe`,
/// `System`) immediately show real kernel object types (`File`, `Key`, `Event`, `Mutant`, ...)
/// on a cold start instead of raw `Type #N` placeholders.
pub(super) fn ensure_type_index_cache_populated() {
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

/// Counts open kernel handles owned by `pid`, grouped by resolved kernel object type name,
/// using only `NtQueryObject(ObjectTypesInformation)` and
/// `NtQuerySystemInformation(SystemExtendedHandleInformation)`.
///
/// Unlike [`enumerate_process_handles`], this never calls `OpenProcess`, `DuplicateHandle`, or
/// spawns `ObjectNameWorker` threads. Returns `(type_name, count)` pairs sorted descending by
/// count, tie-breaking ascending by type name.
pub fn count_process_handles_by_type(pid: u32) -> Result<Vec<(String, usize)>> {
    ensure_type_index_cache_populated();
    let pid_usize = pid as usize;
    let (_total_system_handles, pid_entries) =
        query_system_handles_filtered(|e| e.unique_process_id == pid_usize)?;
    if pid_entries.is_empty() {
        return Ok(Vec::new());
    }

    let mut by_index: FxHashMap<u16, usize> = FxHashMap::default();
    for entry in pid_entries {
        *by_index.entry(entry.object_type_index).or_insert(0) += 1;
    }

    let cache = type_index_cache().read();
    let mut by_name: FxHashMap<String, usize> = FxHashMap::default();
    for (type_idx, count) in by_index {
        let name = cache
            .get(&type_idx)
            .cloned()
            .unwrap_or_else(|| format!("Type#{type_idx}"));
        *by_name.entry(name).or_insert(0) += count;
    }
    drop(cache);

    let mut counts: Vec<(String, usize)> = by_name.into_iter().collect();
    counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(counts)
}

/// Enumerates open handles for `pid` using `NtQuerySystemInformation(SystemExtendedHandleInformation)`
/// with hang-proof bounded timeouts on `NtQueryObject(ObjectNameInformation)`.
pub fn enumerate_process_handles(pid: u32) -> Result<HandleScanResult> {
    enumerate_process_handles_cancellable(pid, || false)
        .map(|scan| scan.expect("unconditional scan cannot be cancelled"))
}

pub(super) fn needs_object_name(kind: &str) -> bool {
    matches!(
        kind,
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
    )
}

pub(super) fn needs_duplicate(kind: Option<&str>) -> bool {
    match kind {
        None | Some("Process" | "Thread") => true,
        Some(kind) => needs_object_name(kind),
    }
}

/// Returns `None` if the caller loses interest. Check between entries so an
/// in-flight name query retains its existing ownership and timeout guarantees.
pub fn enumerate_process_handles_cancellable(
    pid: u32,
    cancelled: impl Fn() -> bool,
) -> Result<Option<HandleScanResult>> {
    if cancelled() {
        return Ok(None);
    }
    ensure_type_index_cache_populated();
    let pid_usize = pid as usize;
    let (_total_system_handles, mut pid_entries) =
        query_system_handles_filtered(|e| e.unique_process_id == pid_usize)?;
    let total_handles = pid_entries.len();

    if cancelled() {
        return Ok(None);
    }
    if total_handles == 0 {
        return Ok(Some(HandleScanResult::default()));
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
        if cancelled() {
            return Ok(None);
        }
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

        // Type, access mask and handle value are already present in the snapshot.
        if let Some(ref src_proc) = proc_handle
            && needs_duplicate(object_type.as_deref())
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
            } else if needs_object_name(type_str) {
                if entry.object != 0
                    && (timed_out_objects.contains(&entry.object)
                        || is_object_actively_stuck(entry.object))
                {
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
                    match worker.query_name(dup, entry.object, FILE_NAME_QUERY_TIMEOUT) {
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

    Ok(Some(HandleScanResult {
        handles,
        total_handles,
        access_denied,
        timed_out_count,
        truncated,
    }))
}

pub(super) fn handle_sort_rank(h: &HandleInfo) -> u8 {
    match (h.object_type.as_str(), h.name.is_some()) {
        ("File", true) => 0,
        ("Key", true) => 1,
        (_, true) => 2,
        ("File", false) => 3,
        _ => 4,
    }
}
/// Discovers the boot-session kernel `object_type_index` for `"File"` handles from the global
/// type cache or by probing a read-only handle to our own executable — BEFORE querying the
/// system handle table so [`query_system_handles_filtered`] can skip 90%+ non-File handles in-place.
pub(super) fn discover_file_type_index_fast() -> Option<u16> {
    {
        let cache = type_index_cache().read();
        if let Some((&idx, _)) = cache.iter().find(|(_, v)| v.as_str() == "File") {
            return Some(idx);
        }
    }

    // Open a benign read-only File handle inside our own process and read `type_index` directly
    // from `NtQueryObject(ObjectTypeInformation)`.
    let probe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::File::open(p).ok());
    if let Some(file) = probe {
        use std::os::windows::io::AsRawHandle as _;
        let raw_val = file.as_raw_handle() as usize;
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
    }

    None
}

/// Rare fallback if both `ObjectTypesInformation` and direct self-probe failed to identify `"File"`:
/// inspects one handle per distinct type index belonging to our own process.
pub(super) fn discover_file_type_index_from_entries(
    entries: &[SystemHandleTableEntryInfoEx],
) -> Option<u16> {
    let my_pid = std::process::id() as usize;
    let mut buf = vec![0u8; 2048];
    let mut seen = FxHashSet::default();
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
pub(super) fn duplicate_from_process(src_proc: HANDLE, handle_value: usize) -> Option<OwnedHandle> {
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

/// Queries `NtQuerySystemInformation(SystemExtendedHandleInformation)` and filters entries
/// in a single pass directly over the raw kernel buffer, returning
/// `(total_system_handles, matching_entries)`.
///
/// Streaming directly from the raw NTAPI buffer avoids allocating a second ~10 MB `Vec` for all
/// ~220,000 system handles when inspecting a single process or scanning for a single object type.
pub(super) fn query_system_handles_filtered<F>(
    mut pred: F,
) -> Result<(usize, Vec<SystemHandleTableEntryInfoEx>)>
where
    F: FnMut(&SystemHandleTableEntryInfoEx) -> bool,
{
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
            let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
                ret_len as usize
            } else {
                buf.len()
            };
            return Ok(parse_filtered_handle_entries(&buf, valid_len, &mut pred));
        }

        if status == STATUS_INFO_LENGTH_MISMATCH {
            let hinted = (ret_len as usize).saturating_add(512 * 1024);
            let next_len = if hinted > buf.len() {
                hinted
            } else {
                buf.len().saturating_mul(2)
            }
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

pub(super) fn parse_filtered_handle_entries<F>(
    buf: &[u8],
    valid_len: usize,
    mut pred: F,
) -> (usize, Vec<SystemHandleTableEntryInfoEx>)
where
    F: FnMut(&SystemHandleTableEntryInfoEx) -> bool,
{
    let usable = valid_len.min(buf.len());
    if usable < size_of::<SystemHandleInformationExHeader>() {
        return (0, Vec::new());
    }
    // SAFETY: Header size checked above.
    let header =
        unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<SystemHandleInformationExHeader>()) };
    let start = size_of::<SystemHandleInformationExHeader>();
    let stride = size_of::<SystemHandleTableEntryInfoEx>();
    let max_entries = usable.saturating_sub(start) / stride;
    let count = header.number_of_handles.min(max_entries);

    let mut matched = Vec::new();
    for i in 0..count {
        // SAFETY: `start + i * stride + stride <= usable <= buf.len()`.
        let entry = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(start + i * stride)
                    .cast::<SystemHandleTableEntryInfoEx>(),
            )
        };
        if pred(&entry) {
            matched.push(entry);
        }
    }
    (count, matched)
}

pub(super) fn collect_pid_info_map() -> Result<FxHashMap<u32, (String, u32)>> {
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
            map.insert(pid, (name, spi.session_id));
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
