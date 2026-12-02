//! Process control actions: Kill, Kill Process Tree, Suspend/Resume, Priority,
//! CPU Affinity, Efficiency Mode (EcoQoS), and Open File Location.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::process::Command;

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::System::Threading::{
    GetPriorityClass, GetProcessAffinityMask, OpenProcess,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE, ProcessPowerThrottling,
    SetPriorityClass, SetProcessAffinityMask, SetProcessInformation, TerminateProcess,
};

use crate::error::{Result, SysError};
use crate::process::collector::{collect_pid_relations, is_efficiency_mode_enabled};
use crate::process::types::{ProcessAffinity, ProcessPriority};
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{nt_success, ntapi};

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

/// Queries the current Win32 priority class of `pid`.
pub fn get_priority(pid: u32) -> Result<ProcessPriority> {
    // SAFETY: Limited read-only query.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(QUERY_LIMITED, pid={pid})")))?;

    // SAFETY: `handle.raw()` is a valid process handle.
    let class = unsafe { GetPriorityClass(handle.raw()) };
    if class == 0 {
        return Err(SysError::last_win32(format!("GetPriorityClass(pid={pid})")));
    }
    ProcessPriority::from_win32(class)
        .ok_or_else(|| SysError::InvalidInput(format!("unrecognized priority class 0x{class:X}")))
}

/// Sets the Win32 priority class of `pid`.
pub fn set_priority(pid: u32, priority: ProcessPriority) -> Result<()> {
    // SAFETY: Standard `OpenProcess` with `PROCESS_SET_INFORMATION`.
    let raw = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(SET_INFO, pid={pid})")))?;

    // SAFETY: `handle.raw()` is valid; `priority.to_win32()` is a valid priority flag.
    let ok = unsafe { SetPriorityClass(handle.raw(), priority.to_win32()) };
    if ok == 0 {
        return Err(SysError::last_win32(format!("SetPriorityClass(pid={pid})")));
    }
    Ok(())
}

/// Queries the CPU affinity mask of `pid` alongside the system's active processor mask.
pub fn get_affinity(pid: u32) -> Result<ProcessAffinity> {
    // SAFETY: `GetProcessAffinityMask` requires `PROCESS_QUERY_INFORMATION` or `PROCESS_QUERY_LIMITED_INFORMATION`.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .or_else(|| {
            // SAFETY: Fallback to limited info handle if full query denied.
            OwnedHandle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
        })
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(affinity query, pid={pid})")))?;

    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    // SAFETY: Output pointers are valid writable memory.
    let ok = unsafe { GetProcessAffinityMask(handle.raw(), &mut proc_mask, &mut sys_mask) };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "GetProcessAffinityMask(pid={pid})"
        )));
    }
    Ok(ProcessAffinity {
        process_mask: proc_mask,
        system_mask: sys_mask,
    })
}

/// Sets the CPU affinity bitmask of `pid`. Rejects zero masks.
pub fn set_affinity(pid: u32, mask: usize) -> Result<()> {
    if mask == 0 {
        return Err(SysError::InvalidInput(
            "CPU affinity mask must select at least one logical processor".to_string(),
        ));
    }
    // SAFETY: `SetProcessAffinityMask` requires `PROCESS_SET_INFORMATION`.
    let raw = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(SET_INFO, pid={pid})")))?;

    // SAFETY: `handle.raw()` is valid and `mask` is non-zero.
    let ok = unsafe { SetProcessAffinityMask(handle.raw(), mask) };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "SetProcessAffinityMask(pid={pid}, mask=0x{mask:X})"
        )));
    }
    Ok(())
}

/// Returns whether EcoQoS (Windows 11 Efficiency Mode) is active for `pid`.
#[must_use]
pub fn get_efficiency_mode(pid: u32) -> bool {
    is_efficiency_mode_enabled(pid)
}

/// Enables or disables Windows 11 Efficiency Mode (EcoQoS + base priority adjustment).
///
/// Matches Windows 11 Task Manager behavior: enabling sets `PROCESS_POWER_THROTTLING_EXECUTION_SPEED`
/// and lowers priority to `Idle`; disabling clears `StateMask` and restores `Normal` priority.
pub fn set_efficiency_mode(pid: u32, enabled: bool) -> Result<()> {
    if pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("refusing to alter Efficiency Mode on system PID {pid}"),
        });
    }
    // SAFETY: `SetProcessInformation` requires `PROCESS_SET_INFORMATION`.
    let raw = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(SET_INFO, pid={pid})")))?;

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    // SAFETY: `state` matches `ProcessPowerThrottling` layout and size.
    let ok = unsafe {
        SetProcessInformation(
            handle.raw(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "SetProcessInformation(ProcessPowerThrottling, pid={pid})"
        )));
    }

    let target_priority = if enabled {
        ProcessPriority::Idle
    } else {
        ProcessPriority::Normal
    };
    let _ = set_priority(pid, target_priority);
    Ok(())
}

/// Opens Windows Explorer with `path` selected.
pub fn open_file_location(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(SysError::NotFound {
            context: format!("file location '{}'", path.display()),
        });
    }
    let select_arg = format!("/select,{}", path.display());
    Command::new("explorer.exe").arg(select_arg).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::collector::ProcessCollector;
    use crate::process::types::ProcessStatus;
    use std::thread;
    use std::time::Duration;

    /// RAII guard ensuring test child process trees are always cleaned up even on assertion failure.
    struct ChildTreeGuard(Option<std::process::Child>);

    impl ChildTreeGuard {
        fn spawn() -> Self {
            let child = Command::new("cmd.exe")
                .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
                .spawn()
                .expect("test child cmd.exe must spawn");
            Self(Some(child))
        }

        fn id(&self) -> u32 {
            self.0.as_ref().unwrap().id()
        }

        fn wait(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.wait();
            }
        }
    }

    impl Drop for ChildTreeGuard {
        fn drop(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = kill_process_tree(c.id());
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    #[test]
    fn guards_against_killing_system_pids_and_zero_affinity() {
        assert!(kill_process(0).unwrap_err().is_access_denied());
        assert!(kill_process(4).unwrap_err().is_access_denied());
        assert!(suspend_process(4).unwrap_err().is_access_denied());
        assert!(set_affinity(std::process::id(), 0).is_err());
    }

    #[test]
    fn lifecycle_priority_affinity_ecoqos_suspend_resume_and_kill_tree_on_test_child() {
        let mut child = ChildTreeGuard::spawn();
        let pid = child.id();
        // Wait briefly for `cmd.exe` to spawn its `ping.exe` child.
        thread::sleep(Duration::from_millis(250));

        // Priority roundtrip.
        set_priority(pid, ProcessPriority::BelowNormal).expect("set BelowNormal");
        assert_eq!(
            get_priority(pid).expect("get priority"),
            ProcessPriority::BelowNormal
        );
        set_priority(pid, ProcessPriority::Normal).expect("restore Normal");

        // Affinity roundtrip (pin to CPU 0, then restore system mask).
        let orig_aff = get_affinity(pid).expect("get affinity");
        assert_ne!(orig_aff.system_mask, 0);
        set_affinity(pid, 1).expect("pin to core 0");
        assert_eq!(
            get_affinity(pid).expect("get pinned affinity").process_mask,
            1
        );
        set_affinity(pid, orig_aff.system_mask).expect("restore full affinity");

        // Efficiency Mode (EcoQoS) toggle.
        set_efficiency_mode(pid, true).expect("enable EcoQoS");
        assert!(get_efficiency_mode(pid), "EcoQoS should report active");
        set_efficiency_mode(pid, false).expect("disable EcoQoS");
        assert!(!get_efficiency_mode(pid), "EcoQoS should report inactive");

        // Suspend -> verify collector detects Suspended -> Resume -> verify Running.
        suspend_process(pid).expect("suspend child");
        thread::sleep(Duration::from_millis(50));
        let mut collector = ProcessCollector::new();
        let procs = collector.collect().expect("collect while suspended");
        let entry = procs
            .iter()
            .find(|p| p.pid == pid)
            .expect("child must exist");
        assert_eq!(entry.status, ProcessStatus::Suspended);

        resume_process(pid).expect("resume child");
        thread::sleep(Duration::from_millis(50));
        let procs = collector.collect().expect("collect after resume");
        let entry = procs
            .iter()
            .find(|p| p.pid == pid)
            .expect("child must exist");
        assert_eq!(entry.status, ProcessStatus::Running);

        // Kill process tree cleans up both `cmd.exe` and its `ping.exe` descendant.
        let report = kill_process_tree(pid).expect("kill_process_tree must succeed");
        assert!(report.terminated.contains(&pid));
        child.wait();
    }
}
