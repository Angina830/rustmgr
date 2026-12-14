use std::ffi::c_void;
use std::mem::size_of;

use windows_sys::Win32::System::Threading::{
    GetPriorityClass, GetProcessAffinityMask, OpenProcess,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, ProcessPowerThrottling, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation,
};

use crate::error::{Result, SysError};
use crate::process::collector::is_efficiency_mode_enabled;
use crate::process::types::{ProcessAffinity, ProcessPriority};
use crate::win32::handle::OwnedHandle;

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
