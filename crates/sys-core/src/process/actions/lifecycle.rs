use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, OpenProcess, PROCESS_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::error::{Result, SysError};
use crate::process::collector::collect_pid_relations;
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{nt_success, ntapi};
use crate::win32::strings::to_wide_null;

/// Terminates a single process by PID (`TerminateProcess` with exit code 1).
pub fn kill_process(pid: u32) -> Result<()> {
    if pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("refusing to terminate critical system PID {pid}"),
        });
    }
    // SAFETY: Standard Win32 `OpenProcess` request for termination.
    let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(TERMINATE, pid={pid})")))?;

    // SAFETY: `handle.raw()` is a valid owned process handle with `PROCESS_TERMINATE`.
    let ok = unsafe { TerminateProcess(handle.raw(), 1) };
    if ok == 0 {
        return Err(SysError::last_win32(format!("TerminateProcess(pid={pid})")));
    }
    Ok(())
}

/// Report returned by [`kill_process_tree`].
#[derive(Debug, Clone, Default)]
pub struct KillTreeReport {
    /// PIDs successfully terminated.
    pub terminated: Vec<u32>,
    /// `(pid, error_message)` pairs for descendants that could not be terminated.
    pub failed: Vec<(u32, String)>,
}

/// Terminates `root_pid` and all of its live creation-time-verified descendant processes.
///
/// Suspends the entire subtree before terminating so self-respawning parent/child
/// trees cannot race while being torn down.
pub fn kill_process_tree(root_pid: u32) -> Result<KillTreeReport> {
    if root_pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("refusing to terminate system process tree {root_pid}"),
        });
    }

    let relations = collect_pid_relations()?;

    let mut by_pid: FxHashMap<u32, i64> = FxHashMap::default();
    let mut children: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for &(pid, _ppid, create_time) in &relations {
        by_pid.insert(pid, create_time);
    }
    if !by_pid.contains_key(&root_pid) {
        return Err(SysError::NotFound {
            context: format!("process {root_pid}"),
        });
    }

    for &(pid, parent_pid, create_time) in &relations {
        if pid != 0
            && parent_pid != pid
            && let Some(&parent_create) = by_pid.get(&parent_pid)
            && (parent_create == 0 || create_time == 0 || parent_create <= create_time)
        {
            children.entry(parent_pid).or_default().push(pid);
        }
    }

    // BFS to collect root + all descendants.
    let mut subtree = Vec::new();
    let mut visited = FxHashSet::default();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(root_pid);
    visited.insert(root_pid);
    while let Some(pid) = queue.pop_front() {
        subtree.push(pid);
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if visited.insert(kid) {
                    queue.push_back(kid);
                }
            }
        }
    }

    // Best-effort suspend first to stop respawning before killing leaves -> root.
    for &pid in &subtree {
        let _ = suspend_process(pid);
    }

    let mut report = KillTreeReport::default();
    for &pid in subtree.iter().rev() {
        match kill_process(pid) {
            Ok(()) => report.terminated.push(pid),
            Err(e) => report.failed.push((pid, e.to_string())),
        }
    }
    Ok(report)
}

/// Suspends all threads in the target process via `NtSuspendProcess`.
pub fn suspend_process(pid: u32) -> Result<()> {
    if pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("refusing to suspend system PID {pid}"),
        });
    }
    let api = ntapi()?;
    // SAFETY: Opens process with `PROCESS_SUSPEND_RESUME`.
    let raw = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(SUSPEND_RESUME, pid={pid})")))?;

    // SAFETY: `handle.raw()` is a valid owned process handle.
    let status = unsafe { (api.NtSuspendProcess)(handle.raw()) };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(
            status,
            format!("NtSuspendProcess(pid={pid})"),
        ));
    }
    Ok(())
}

/// Resumes a previously suspended process via `NtResumeProcess`.
pub fn resume_process(pid: u32) -> Result<()> {
    let api = ntapi()?;
    // SAFETY: Opens process with `PROCESS_SUSPEND_RESUME`.
    let raw = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(SUSPEND_RESUME, pid={pid})")))?;

    // SAFETY: `handle.raw()` is a valid owned process handle.
    let status = unsafe { (api.NtResumeProcess)(handle.raw()) };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(
            status,
            format!("NtResumeProcess(pid={pid})"),
        ));
    }
    Ok(())
}

/// Returns `true` if `process_name` refers to the Windows desktop shell (`explorer.exe`).
#[must_use]
pub fn is_windows_explorer(process_name: &str) -> bool {
    process_name.eq_ignore_ascii_case("explorer.exe")
}

/// Safely restarts the Windows desktop shell (`explorer.exe`) instead of leaving the user
/// without a taskbar or desktop.
pub fn restart_explorer(pid: u32) -> Result<()> {
    // Open with TERMINATE | SYNCHRONIZE so we can wait briefly for clean exit before respawning.
    // SAFETY: Standard Win32 `OpenProcess`.
    let raw = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .or_else(|| {
            // SAFETY: Fallback to terminate-only handle if synchronize denied.
            OwnedHandle::new(unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) })
        })
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(restart explorer, pid={pid})")))?;

    // SAFETY: `handle.raw()` is a valid owned handle with `PROCESS_TERMINATE`.
    let ok = unsafe { TerminateProcess(handle.raw(), 0) };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "TerminateProcess(explorer, pid={pid})"
        )));
    }
    // Wait up to 1.5s for the old shell instance to finish tearing down.
    // SAFETY: `WaitForSingleObject` on a valid process handle is safe (returns WAIT_FAILED if no SYNCHRONIZE).
    unsafe {
        WaitForSingleObject(handle.raw(), 1_500);
    }
    std::thread::sleep(Duration::from_millis(120));

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let explorer_exe = PathBuf::from(sys_root).join("explorer.exe");
    if explorer_exe.exists() {
        Command::new(explorer_exe).spawn()?;
    } else {
        Command::new("explorer.exe").spawn()?;
    }
    Ok(())
}

/// Restarts a running process by snapshotting its command line and working directory from PEB
/// before termination, waiting cleanly for exit, and relaunching it.
///
/// Returns `Ok(Some(new_pid))` when relaunched via `CreateProcessW`, or `Ok(None)` when
/// delegated to shell (`explorer.exe` / fallback `ShellExecuteW`).
pub fn restart_process(pid: u32, fallback_exe: Option<&Path>) -> Result<Option<u32>> {
    if pid <= 4 || pid == std::process::id() {
        return Err(SysError::AccessDenied {
            context: format!("refusing to restart protected PID {pid}"),
        });
    }

    let peb = crate::inspector::peb::inspect_peb(pid).ok();
    let image_path = peb
        .as_ref()
        .and_then(|p| p.image_path.as_deref())
        .map(PathBuf::from)
        .or_else(|| fallback_exe.map(Path::to_path_buf));

    if let Some(ref img) = image_path
        && let Some(fname) = img.file_name().and_then(|n| n.to_str())
        && is_windows_explorer(fname)
    {
        restart_explorer(pid)?;
        return Ok(None);
    }

    let cmdline = peb
        .as_ref()
        .and_then(|p| p.command_line.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| image_path.as_ref().map(|p| format!("\"{}\"", p.display())))
        .ok_or_else(|| SysError::NotFound {
            context: format!("unable to resolve launch command for PID {pid}"),
        })?;
    let cwd = peb
        .as_ref()
        .and_then(|p| p.current_directory.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && Path::new(s).is_dir())
        .map(str::to_string);

    // Hold a synchronize handle BEFORE terminating so single-instance apps release locks first.
    // SAFETY: Standard read-only wait handle.
    let sync_handle = OwnedHandle::new(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) });
    kill_process(pid)?;
    if let Some(ref h) = sync_handle {
        // SAFETY: `h.raw()` is a valid `PROCESS_SYNCHRONIZE` handle.
        unsafe {
            WaitForSingleObject(h.raw(), 2_500);
        }
    }

    let mut cmd_wide = to_wide_null(&cmdline);
    let cwd_wide = cwd.as_deref().map(to_wide_null);
    let cwd_ptr = cwd_wide.as_ref().map_or(null(), |w| w.as_ptr());

    // SAFETY: Zero-initialized Win32 `STARTUPINFOW` and `PROCESS_INFORMATION`.
    let mut si: STARTUPINFOW = unsafe { zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };

    // SAFETY: `cmd_wide` is a mutable NUL-terminated UTF-16 buffer as required by `CreateProcessW`.
    let ok = unsafe {
        CreateProcessW(
            null(),
            cmd_wide.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            cwd_ptr,
            &si,
            &mut pi,
        )
    };
    if ok != 0 {
        let new_pid = pi.dwProcessId;
        let _ = OwnedHandle::new(pi.hProcess);
        let _ = OwnedHandle::new(pi.hThread);
        return Ok(Some(new_pid));
    }

    if let Some(ref exe) = image_path {
        let verb = to_wide_null("open");
        let file = to_wide_null(exe.as_os_str());
        // SAFETY: Fallback `ShellExecuteW` when direct `CreateProcessW` fails (e.g. manifest/assoc).
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                null(),
                cwd_ptr,
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) > 32 {
            return Ok(None);
        }
    }

    Err(SysError::last_win32(format!("CreateProcessW({cmdline})")))
}
