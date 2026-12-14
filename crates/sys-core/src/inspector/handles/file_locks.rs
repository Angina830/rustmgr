use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Instant;

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, NO_ERROR};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, GetFinalPathNameByHandleW, GetFullPathNameW,
    GetLongPathNameW, OPEN_EXISTING, VOLUME_NAME_NT,
};
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_DUP_HANDLE};

use crate::error::{Result, SysError};
use crate::process::metadata::query_process_exe_path;
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::SystemHandleTableEntryInfoEx;
use crate::win32::strings::{DosDeviceMapper, from_wide_null, strip_verbatim_prefix, to_wide_null};

use super::enumerate::*;
use super::object_name::*;
use super::*;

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
    // Never call `std::fs::canonicalize` / `exists()` / `CreateFileW` on a named pipe path —
    // opening a live synchronous named pipe can connect or block indefinitely.
    let (canonical, target_nt, is_dir) = if is_pipe_query {
        (raw_path, None, false)
    } else {
        let canon = canonicalize_query_path(&raw_path);
        let dir = canon.is_dir();
        let nt_path = query_final_nt_path(&canon);
        (canon, nt_path, dir)
    };

    // 1. Query Windows Restart Manager (fast, works without admin for regular files).
    let rm_hits = if !is_pipe_query && !is_dir && canonical.exists() {
        query_restart_manager_lockers(&canonical).unwrap_or_default()
    } else {
        Vec::new()
    };

    // Capture PID -> (process_name, session_id) once so we can both prioritize interactive
    // same-session processes ahead of Session 0 services during handle scanning AND enrich
    // the final results without a second `NtQuerySystemInformation` call.
    let proc_info = collect_pid_info_map().unwrap_or_default();

    // 2. Run hang-proof NT handle scan across accessible processes (handles directories & non-RM locks).
    // Prioritize PIDs already reported by Restart Manager, then processes in the caller's
    // Windows session ahead of Session 0 system services.
    let priority_pids: Vec<u32> = rm_hits.iter().map(|(pid, _)| *pid).collect();
    let handle_hits = scan_handles_for_path(
        &canonical,
        target_nt.as_deref(),
        is_dir,
        &priority_pids,
        &proc_info,
    )
    .unwrap_or_default();

    // 3. Merge by PID and enrich with live process names + exe paths.
    let mut by_pid: FxHashMap<u32, FileLockerInfo> = FxHashMap::default();

    for (pid, app_name) in rm_hits {
        let process_name = proc_info
            .get(&pid)
            .map(|(name, _)| name.clone())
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
                process_name: proc_info
                    .get(&pid)
                    .map(|(name, _)| name.clone())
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

pub(super) fn query_restart_manager_lockers(path: &Path) -> Result<Vec<(u32, Option<String>)>> {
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

pub(super) fn scan_handles_for_path(
    canonical: &Path,
    target_nt: Option<&str>,
    is_dir: bool,
    priority_pids: &[u32],
    proc_info: &FxHashMap<u32, (String, u32)>,
) -> Result<Vec<(u32, u64, String)>> {
    ensure_type_index_cache_populated();
    let dos_mapper = DosDeviceMapper::capture();
    let target_dos_lower = normalize_path_for_match(&canonical.to_string_lossy());
    let target_dir_prefix = format!("{target_dos_lower}\\");
    let target_nt_lower = target_nt.map(normalize_path_for_match);
    let target_nt_dir_prefix = target_nt_lower.as_deref().map(|s| format!("{s}\\"));
    let is_pipe_target = target_dos_lower.starts_with(r"\\.\pipe\")
        || target_dos_lower.starts_with(r"\device\namedpipe\");

    let mut file_type_index = discover_file_type_index_fast();
    let (_total_system_handles, entries) = query_system_handles_filtered(|e| {
        let pid = e.unique_process_id as u32;
        if pid <= 4 {
            return false;
        }
        file_type_index.is_none_or(|fti| e.object_type_index == fti)
    })?;
    if file_type_index.is_none() {
        file_type_index = discover_file_type_index_from_entries(&entries);
    }

    let mut by_pid: FxHashMap<u32, Vec<SystemHandleTableEntryInfoEx>> = FxHashMap::default();
    for e in entries {
        if let Some(fti) = file_type_index
            && e.object_type_index != fti
        {
            continue;
        }
        by_pid
            .entry(e.unique_process_id as u32)
            .or_default()
            .push(e);
    }

    let priority_set: FxHashSet<u32> = priority_pids.iter().copied().collect();
    let my_session = proc_info.get(&std::process::id()).map(|(_, s)| *s);
    let mut pid_groups: Vec<(u32, Vec<SystemHandleTableEntryInfoEx>)> =
        by_pid.into_iter().collect();
    pid_groups.sort_unstable_by_key(|(pid, _)| {
        let tier: u8 = if priority_set.contains(pid) {
            0
        } else if my_session.is_some_and(|ms| proc_info.get(pid).is_some_and(|(_, s)| *s == ms)) {
            1
        } else {
            2
        };
        (tier, *pid)
    });

    let mut worker = if is_pipe_target {
        ObjectNameWorker::new_lazy_pipe(MAX_ABANDONED_PIPE_WORKERS)
    } else {
        ObjectNameWorker::new_lazy_main(MAX_ABANDONED_WORKERS)
    };
    let mut bad_objects: FxHashSet<usize> = FxHashSet::default();
    let mut long_path_cache: FxHashMap<String, Option<String>> = FxHashMap::default();
    let mut scratch_buf = vec![0u8; 4096];
    let started = Instant::now();
    let mut matches = Vec::new();

    'outer: for (pid, pid_handles) in pid_groups {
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
            if entry.object != 0
                && (bad_objects.contains(&entry.object) || is_object_actively_stuck(entry.object))
            {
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

            match worker.query_name(dup, entry.object, FILE_NAME_QUERY_TIMEOUT) {
                NameQueryOutcome::Resolved(Some(nt_name)) => {
                    let mut dos_path = dos_mapper.nt_to_dos(&nt_name);
                    let norm = normalize_path_for_match(&dos_path);
                    let mut matched =
                        path_matches_target(&norm, &target_dos_lower, &target_dir_prefix, is_dir);

                    // Windows `NtQueryObject(ObjectNameInformation)` preserves NTFS 8.3 short
                    // path components used at `CreateFileW` time (e.g. `C:\Users\RUNNER~1\...`
                    // on GitHub Actions or legacy tools), whereas `canonicalize` resolves to
                    // the long name (`C:\Users\runneradmin\...`). Expand `'~'`-bearing DOS
                    // paths via cached `GetLongPathNameW` before concluding non-match.
                    if !matched
                        && !is_pipe_target
                        && dos_path.contains('~')
                        && same_drive_if_dos(&norm, &target_dos_lower)
                        && let Some(expanded) =
                            expand_long_path_cached(&dos_path, &mut long_path_cache)
                    {
                        let expanded_norm = normalize_path_for_match(&expanded);
                        if path_matches_target(
                            &expanded_norm,
                            &target_dos_lower,
                            &target_dir_prefix,
                            is_dir,
                        ) {
                            dos_path = expanded;
                            matched = true;
                        }
                    }

                    // Fallback for drive-letterless mounted volumes or non-standard NT device
                    // mappings: compare normalized NT device paths directly.
                    if !matched
                        && let (Some(t_nt), Some(t_nt_prefix)) =
                            (target_nt_lower.as_deref(), target_nt_dir_prefix.as_deref())
                    {
                        let nt_norm = normalize_path_for_match(&nt_name);
                        if path_matches_target(&nt_norm, t_nt, t_nt_prefix, is_dir) {
                            matched = true;
                        }
                    }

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

pub(super) fn canonicalize_query_path(raw_path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(raw_path) {
        return strip_verbatim_prefix(&canon);
    }
    // Fallback when `std::fs::canonicalize` fails (e.g. delete-pending, restricted leaf, or
    // nonexistent path inside an existing 8.3 short directory): normalize to an absolute long
    // path via Win32 `GetFullPathNameW` + `GetLongPathNameW`.
    let raw_str = raw_path.to_string_lossy();
    let full = get_full_path_name(&raw_str).unwrap_or_else(|| raw_str.into_owned());
    let mut cache = FxHashMap::default();
    let expanded = expand_long_path_cached(&full, &mut cache).unwrap_or(full);
    strip_verbatim_prefix(Path::new(&expanded))
}

/// Queries the target path's canonical NT device path (`VOLUME_NAME_NT`) via a metadata-only
/// `CreateFileW(dwDesiredAccess = 0)` handle (safe on directories and `FILE_SHARE_NONE` locks).
pub(super) fn query_final_nt_path(path: &Path) -> Option<String> {
    let wide = to_wide_null(path);
    // SAFETY: `dwDesiredAccess = 0` reads metadata without conflicting with `FILE_SHARE_NONE`;
    // `FILE_FLAG_BACKUP_SEMANTICS` allows opening both files and directories.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    let handle = OwnedHandle::new(raw)?;
    let mut buf = vec![0u16; 512];
    // SAFETY: `handle` is a valid filesystem handle; `buf` has capacity `buf.len()`.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle.raw(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            VOLUME_NAME_NT,
        )
    };
    if len == 0 {
        return None;
    }
    if (len as usize) >= buf.len() {
        buf.resize(len as usize + 1, 0);
        // SAFETY: Resized `buf` matches required length `len`.
        let len2 = unsafe {
            GetFinalPathNameByHandleW(
                handle.raw(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_NT,
            )
        };
        if len2 == 0 || (len2 as usize) >= buf.len() {
            return None;
        }
        return Some(String::from_utf16_lossy(&buf[..len2 as usize]));
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(super) fn get_full_path_name(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let wide = to_wide_null(path);
    let mut buf = vec![0u16; wide.len().max(260)];
    // SAFETY: `wide` is NUL-terminated UTF-16; `buf` has capacity `buf.len()`.
    let len = unsafe {
        GetFullPathNameW(
            wide.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            null_mut(),
        )
    };
    if len == 0 {
        return None;
    }
    if (len as usize) >= buf.len() {
        buf.resize(len as usize + 1, 0);
        // SAFETY: Resized `buf` matches required length `len`.
        let len2 = unsafe {
            GetFullPathNameW(
                wide.as_ptr(),
                buf.len() as u32,
                buf.as_mut_ptr(),
                null_mut(),
            )
        };
        if len2 == 0 || (len2 as usize) >= buf.len() {
            return None;
        }
        return Some(String::from_utf16_lossy(&buf[..len2 as usize]));
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(super) fn get_long_path_name(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let query: Cow<'_, str> = if path.len() >= 248 && !path.starts_with(r"\\?\") {
        if let Some(unc) = path.strip_prefix(r"\\") {
            Cow::Owned(format!(r"\\?\UNC\{unc}"))
        } else {
            Cow::Owned(format!(r"\\?\{path}"))
        }
    } else {
        Cow::Borrowed(path)
    };
    let wide = to_wide_null(query.as_ref());
    let mut buf = vec![0u16; wide.len().max(260)];
    // SAFETY: `wide` is NUL-terminated UTF-16; `buf` is writable with capacity `buf.len()`.
    let len = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    let out = if (len as usize) >= buf.len() {
        buf.resize(len as usize + 1, 0);
        // SAFETY: Resized `buf` matches required length `len`.
        let len2 = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if len2 == 0 || (len2 as usize) >= buf.len() {
            return None;
        }
        String::from_utf16_lossy(&buf[..len2 as usize])
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    };
    Some(
        strip_verbatim_prefix(Path::new(&out))
            .to_string_lossy()
            .into_owned(),
    )
}

/// Splits `path` immediately after the deepest path component containing `'~'` (NTFS 8.3 short
/// name marker such as `RUNNER~1` or `LONG_F~1.TXT`).
pub(super) fn split_at_last_tilde_component(path: &str) -> Option<(&str, &str)> {
    let tilde_pos = path.rfind('~')?;
    match path[tilde_pos..].find('\\') {
        Some(rel_sep) => {
            let split_at = tilde_pos + rel_sep;
            Some((&path[..split_at], &path[split_at..]))
        }
        None => Some((path, "")),
    }
}

/// Expands NTFS 8.3 short path components in `dos_path` using cached `GetLongPathNameW` prefix
/// lookups. If the leaf no longer exists on disk (e.g. delete-pending or transient `~$` lock
/// file), walks up to the deepest resolvable `'~'`-bearing ancestor prefix and re-attaches the
/// untouched suffix.
pub(super) fn expand_long_path_cached(
    dos_path: &str,
    cache: &mut FxHashMap<String, Option<String>>,
) -> Option<String> {
    let (mut prefix, mut suffix_start) = {
        let (p, s) = split_at_last_tilde_component(dos_path)?;
        (p, dos_path.len() - s.len())
    };

    loop {
        let key = prefix.to_lowercase();
        let resolved = if let Some(cached) = cache.get(&key) {
            cached.clone()
        } else {
            let long = get_long_path_name(prefix);
            cache.insert(key, long.clone());
            long
        };

        if let Some(long_prefix) = resolved {
            let suffix = &dos_path[suffix_start..];
            return if suffix.is_empty() {
                Some(long_prefix)
            } else {
                Some(format!("{long_prefix}{suffix}"))
            };
        }

        let sep = prefix.rfind('\\')?;
        let parent = &prefix[..sep];
        let (next_prefix, next_suffix) = split_at_last_tilde_component(parent)?;
        prefix = next_prefix;
        suffix_start = parent.len() - next_suffix.len();
    }
}

pub(super) fn same_drive_if_dos(a: &str, b: &str) -> bool {
    let drive = |s: &str| -> Option<u8> {
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            Some(bytes[0].to_ascii_lowercase())
        } else {
            None
        }
    };
    match (drive(a), drive(b)) {
        (Some(da), Some(db)) => da == db,
        _ => true,
    }
}

pub(super) fn path_matches_target(
    candidate_norm: &str,
    target_norm: &str,
    target_dir_prefix: &str,
    is_dir: bool,
) -> bool {
    if is_dir {
        candidate_norm == target_norm || candidate_norm.starts_with(target_dir_prefix)
    } else {
        candidate_norm == target_norm
    }
}

pub(super) fn normalize_path_for_match(path: &str) -> String {
    let normalized_slashes = path.trim().replace('/', "\\");
    // NTFS paths are Unicode case-insensitive (not ASCII-only), so use `.to_lowercase()`
    // to match Cyrillic / non-ASCII filenames and directory names accurately.
    let lower = normalized_slashes.to_lowercase();
    let stripped = if let Some(rest) = lower.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = lower.strip_prefix(r"\??\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = lower.strip_prefix(r"\\?\pipe\") {
        format!(r"\\.\pipe\{rest}")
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
