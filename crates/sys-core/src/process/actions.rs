//! Process control actions: Kill, Kill Process Tree, Suspend/Resume, Priority,
//! CPU Affinity, Efficiency Mode (EcoQoS), and Open File Location.

use std::ffi::c_void;
use std::io::Read as _;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::Foundation::{HWND, LPARAM, S_FALSE, S_OK};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetPriorityClass, GetProcessAffinityMask, OpenProcess, PROCESS_INFORMATION,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    ProcessPowerThrottling, STARTUPINFOW, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
    HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows_sys::core::BOOL;

use crate::error::{Result, SysError};
use crate::process::collector::{collect_pid_relations, is_efficiency_mode_enabled};
use crate::process::types::{ProcessAffinity, ProcessPriority};
use crate::win32::handle::{OwnedHandle, OwnedRegKey};
use crate::win32::ntapi::{nt_success, ntapi};
use crate::win32::strings::{from_wide_null, to_wide_null};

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

/// Opens the user's configured default file manager (such as RustyFiles, Files, or Explorer)
/// at `path`, selecting the target file whenever supported.
pub fn open_file_location(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(SysError::NotFound {
            context: format!("file location '{}'", path.display()),
        });
    }

    // Respect per-user custom file manager registered under `HKCU\Software\Classes\Folder\shell\open\command`
    // (or `Directory\shell\open\command`), e.g. RustyFiles, Files, OneCommander, Directory Opus.
    if let Some(custom_exe) = detect_custom_file_manager() {
        let exe_lower = custom_exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if matches!(exe_lower.as_str(), "rustyfiles.exe" | "files.exe") {
            let select_arg = format!("/select,{}", path.display());
            Command::new(&custom_exe).arg(select_arg).spawn()?;
            return Ok(());
        }

        let target_dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new(&custom_exe).arg(target_dir).spawn()?;
        return Ok(());
    }

    // Windows Explorer uses a custom parser that requires `/select,"<path>"` (NOT `"/select,<path>"`)
    // when paths contain spaces.
    let raw_select = format!("/select,\"{}\"", path.display());
    Command::new("explorer.exe").raw_arg(raw_select).spawn()?;
    Ok(())
}

fn detect_custom_file_manager() -> Option<PathBuf> {
    let candidates: [(HKEY, &str); 4] = [
        (
            HKEY_CURRENT_USER,
            r"Software\Classes\Folder\shell\open\command",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Classes\Directory\shell\open\command",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Classes\Folder\shell\open\command",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Classes\Directory\shell\open\command",
        ),
    ];
    for (root, subkey) in candidates {
        if let Some(cmd) = read_reg_default_command(root, subkey)
            && let Some(exe) = parse_shell_command_exe(&cmd)
        {
            let name = exe
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name != "explorer.exe" && exe.exists() {
                return Some(exe);
            }
        }
    }
    None
}

fn read_reg_default_command(root: HKEY, subkey: &str) -> Option<String> {
    let wide = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Standard read-only registry open.
    if unsafe { RegOpenKeyExW(root, wide.as_ptr(), 0, KEY_READ, &mut raw_key) } != 0 {
        return None;
    }
    let key = OwnedRegKey::new(raw_key)?;
    let mut reg_type = 0u32;
    let mut buf = vec![0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: Null value name reads the key's `(Default)` value into `buf`.
    let rc = unsafe {
        RegQueryValueExW(
            key.raw(),
            null(),
            null(),
            &mut reg_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut bytes,
        )
    };
    if rc == 0 && (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ) {
        let count = ((bytes as usize) / 2).min(buf.len());
        let val = from_wide_null(&buf[..count]).trim().to_string();
        if !val.is_empty() {
            return Some(if reg_type == REG_EXPAND_SZ {
                expand_env_vars(&val)
            } else {
                val
            });
        }
    }
    None
}

/// Expands Windows `%VAR%` environment placeholders (used in `REG_EXPAND_SZ` shell commands).
#[must_use]
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var_name = &after[..end];
            if !var_name.is_empty()
                && let Ok(val) = std::env::var(var_name)
            {
                out.push_str(&val);
            } else {
                out.push('%');
                out.push_str(var_name);
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Extracts the executable path from a Windows shell command template like
/// `"C:\Path With Spaces\rustyfiles.exe" "%1"`.
#[must_use]
pub fn parse_shell_command_exe(command_template: &str) -> Option<PathBuf> {
    let trimmed = command_template.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw_exe = if let Some(after_quote) = trimmed.strip_prefix('"') {
        let end = after_quote.find('"')?;
        &after_quote[..end]
    } else {
        trimmed.split_whitespace().next()?
    };
    let exe_trimmed = raw_exe.trim();
    if exe_trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(exe_trimmed))
    }
}

/// Splits a user-entered "Run new task" command line into `(program, optional_arguments)`.
#[must_use]
pub fn split_command_line(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = after_quote.find('"') {
            let prog = after_quote[..end_quote].trim().to_string();
            let args = after_quote[end_quote + 1..].trim().to_string();
            if prog.is_empty() {
                None
            } else {
                Some((prog, args))
            }
        } else {
            Some((after_quote.trim().to_string(), String::new()))
        }
    } else if let Some((prog, args)) = trimmed.split_once(char::is_whitespace) {
        Some((prog.trim().to_string(), args.trim().to_string()))
    } else {
        Some((trimmed.to_string(), String::new()))
    }
}

/// Launches a program, folder, URL, or command via Win32 `ShellExecuteW` (matching Windows
/// Task Manager's "Run new task" dialog, with optional UAC elevation via `"runas"`).
pub fn run_new_task(command_line: &str, elevated: bool) -> Result<()> {
    let Some((program, args)) = split_command_line(command_line) else {
        return Err(SysError::InvalidInput(
            "Enter a program, folder, or command to run".to_string(),
        ));
    };

    let verb = to_wide_null(if elevated { "runas" } else { "open" });
    let file = to_wide_null(&program);
    let params = (!args.is_empty()).then(|| to_wide_null(&args));
    let params_ptr = params.as_ref().map_or(null(), |v| v.as_ptr());

    // SAFETY: All wide string pointers are valid NUL-terminated UTF-16 slices.
    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params_ptr,
            null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code <= 32 {
        return Err(SysError::Win32 {
            code: code.max(0) as u32,
            context: format!("ShellExecuteW('{program}')"),
        });
    }
    Ok(())
}

/// Sets or clears `WS_EX_TOPMOST` (`HWND_TOPMOST` / `HWND_NOTOPMOST`) on all visible top-level
/// windows owned by the current process.
pub fn set_current_process_windows_topmost(topmost: bool) -> Result<()> {
    struct EnumCtx {
        target_pid: u32,
        hwnds: Vec<HWND>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `EnumCtx` alive for the duration of `EnumWindows`.
        let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` is supplied by Windows `EnumWindows`.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == ctx.target_pid
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        {
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)) == 0 {
                ctx.hwnds.push(hwnd);
            }
        }
        1
    }

    let mut ctx = EnumCtx {
        target_pid: std::process::id(),
        hwnds: Vec::new(),
    };
    // SAFETY: Callback mutates `ctx` synchronously on this thread.
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
    }

    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    for hwnd in ctx.hwnds {
        // SAFETY: `hwnd` belongs to our own process and is a valid top-level window.
        let ok = unsafe {
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        if ok == 0 {
            return Err(SysError::last_win32("SetWindowPos(TOPMOST)"));
        }
    }
    Ok(())
}

/// Opens Windows Explorer's native File Properties sheet (`ShellExecuteExW("properties")`)
/// for `path`.
pub fn open_file_properties(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(SysError::NotFound {
            context: path.display().to_string(),
        });
    }
    let verb = to_wide_null("properties");
    let file = to_wide_null(path.as_os_str());
    // SAFETY: Initialize COM STA cleanly for shell property-sheet extensions on this thread.
    let com_hr = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let com_ok = com_hr == S_OK || com_hr == S_FALSE;

    // SAFETY: Zero-initialized `SHELLEXECUTEINFOW` with exact `cbSize` and valid UTF-16 pointers.
    let mut sei: SHELLEXECUTEINFOW = unsafe { zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_INVOKEIDLIST;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.nShow = SW_SHOWNORMAL;

    // SAFETY: `sei` points to valid nul-terminated wide strings alive across the call.
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if com_ok {
        // SAFETY: Matches successful `CoInitializeEx` on the same thread.
        unsafe { CoUninitialize() };
    }
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "ShellExecuteExW(properties, {})",
            path.display()
        )));
    }
    Ok(())
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Builds a sanitized Google Search URL for investigating an executable/process name.
#[must_use]
pub fn google_process_search_url(process_name: &str) -> String {
    let trimmed = process_name.trim();
    let query = percent_encode_component(&format!("{trimmed} process windows"));
    format!("https://www.google.com/search?q={query}")
}

/// Builds a VirusTotal file lookup URL for a lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn virustotal_file_url(sha256_hex: &str) -> String {
    let clean: String = sha256_hex
        .trim()
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    format!("https://www.virustotal.com/gui/file/{clean}")
}

/// Opens a strictly validated `https://` URL in the user's default browser.
pub fn open_url_in_browser(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") || trimmed.len() <= "https://".len() {
        return Err(SysError::InvalidInput(
            "Only https:// URLs may be opened in the browser".to_string(),
        ));
    }
    let verb = to_wide_null("open");
    let target = to_wide_null(trimmed);
    // SAFETY: `verb` and `target` are NUL-terminated UTF-16 slices alive across `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code <= 32 {
        return Err(SysError::Win32 {
            code: code.max(0) as u32,
            context: format!("ShellExecuteW({trimmed})"),
        });
    }
    Ok(())
}

/// Streams `path` in 64 KiB chunks and returns its lowercase SHA-256 hex digest using Win32 CNG.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    struct AlgGuard(BCRYPT_ALG_HANDLE);
    impl Drop for AlgGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid algorithm handle opened by `BCryptOpenAlgorithmProvider`.
                unsafe {
                    BCryptCloseAlgorithmProvider(self.0, 0);
                }
            }
        }
    }
    struct HashGuard(BCRYPT_HASH_HANDLE);
    impl Drop for HashGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid hash handle created by `BCryptCreateHash`.
                unsafe {
                    BCryptDestroyHash(self.0);
                }
            }
        }
    }

    let mut file = std::fs::File::open(path)?;
    let mut alg: BCRYPT_ALG_HANDLE = null_mut();
    // SAFETY: Opens stateless CNG SHA-256 algorithm provider.
    let status =
        unsafe { BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, null(), 0) };
    if !nt_success(status) || alg.is_null() {
        return Err(SysError::from_ntstatus(
            status,
            "BCryptOpenAlgorithmProvider(SHA256)",
        ));
    }
    let alg_guard = AlgGuard(alg);

    let mut hash: BCRYPT_HASH_HANDLE = null_mut();
    // SAFETY: `alg_guard.0` is an open SHA-256 provider handle.
    let status = unsafe { BCryptCreateHash(alg_guard.0, &mut hash, null_mut(), 0, null(), 0, 0) };
    if !nt_success(status) || hash.is_null() {
        return Err(SysError::from_ntstatus(status, "BCryptCreateHash(SHA256)"));
    }
    let hash_guard = HashGuard(hash);

    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        // SAFETY: `hash_guard.0` is valid and `buf[..read]` is initialized.
        let status = unsafe { BCryptHashData(hash_guard.0, buf.as_ptr(), read as u32, 0) };
        if !nt_success(status) {
            return Err(SysError::from_ntstatus(status, "BCryptHashData(SHA256)"));
        }
    }

    let mut digest = [0u8; 32];
    // SAFETY: `digest` is exact 32-byte SHA-256 output buffer.
    let status =
        unsafe { BCryptFinishHash(hash_guard.0, digest.as_mut_ptr(), digest.len() as u32, 0) };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(status, "BCryptFinishHash(SHA256)"));
    }

    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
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
    fn parses_shell_commands_and_detects_explorer() {
        assert!(is_windows_explorer("explorer.exe"));
        assert!(is_windows_explorer("EXPLORER.EXE"));
        assert!(!is_windows_explorer("notepad.exe"));

        assert_eq!(
            parse_shell_command_exe(
                r#""C:\Users\zakur\AppData\Local\rustyfiles\current\rustyfiles.exe" "%1""#
            ),
            Some(PathBuf::from(
                r"C:\Users\zakur\AppData\Local\rustyfiles\current\rustyfiles.exe"
            ))
        );
        assert_eq!(
            parse_shell_command_exe(r"C:\Windows\Explorer.exe %1"),
            Some(PathBuf::from(r"C:\Windows\Explorer.exe"))
        );
        assert_eq!(parse_shell_command_exe("   "), None);

        assert_eq!(
            split_command_line(r#""C:\Program Files\App\tool.exe" --flag 1"#),
            Some((
                r"C:\Program Files\App\tool.exe".to_string(),
                "--flag 1".to_string()
            ))
        );
        assert_eq!(
            split_command_line("cmd /k dir"),
            Some(("cmd".to_string(), "/k dir".to_string()))
        );
        assert_eq!(
            split_command_line("notepad"),
            Some(("notepad".to_string(), String::new()))
        );
        assert_eq!(split_command_line("  "), None);

        let expanded = expand_env_vars(r"%SystemRoot%\explorer.exe");
        assert!(
            !expanded.contains("%SystemRoot%")
                && expanded.to_ascii_lowercase().ends_with("explorer.exe"),
            "expected SystemRoot expansion, got '{expanded}'"
        );
        assert_eq!(
            expand_env_vars(r"%NONEXISTENT_RUSTMGR_VAR%\bin"),
            r"%NONEXISTENT_RUSTMGR_VAR%\bin"
        );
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

        // Efficiency Mode (EcoQoS) toggle: Windows updates ProcessPowerThrottling asynchronously
        // (~1-15ms), so poll briefly for kernel propagation before asserting.
        let wait_eco_state = |expected: bool| -> bool {
            for _ in 0..40 {
                if get_efficiency_mode(pid) == expected {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        };
        set_efficiency_mode(pid, true).expect("enable EcoQoS");
        assert!(wait_eco_state(true), "EcoQoS should report active");
        set_efficiency_mode(pid, false).expect("disable EcoQoS");
        assert!(wait_eco_state(false), "EcoQoS should report inactive");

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

    #[test]
    fn sha256_matches_nist_vectors_and_url_builders_reject_unsafe_schemes() {
        let dir = std::env::temp_dir().join(format!("rustmgr-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let empty_file = dir.join("empty.bin");
        let abc_file = dir.join("abc.txt");
        std::fs::write(&empty_file, b"").expect("write empty");
        std::fs::write(&abc_file, b"abc").expect("write abc");

        assert_eq!(
            compute_file_sha256(&empty_file).expect("sha256 empty"),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            compute_file_sha256(&abc_file).expect("sha256 abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);

        let google = google_process_search_url("svchost.exe & calc");
        assert!(google.starts_with("https://www.google.com/search?q="));
        assert!(google.contains("svchost.exe%20%26%20calc"));

        let vt = virustotal_file_url("ABCDEF012345");
        assert_eq!(vt, "https://www.virustotal.com/gui/file/abcdef012345");

        assert!(open_url_in_browser("http://example.com").is_err());
        assert!(open_url_in_browser("file:///C:/Windows/win.ini").is_err());
        assert!(open_url_in_browser("javascript:alert(1)").is_err());
        assert!(open_url_in_browser("https://").is_err());
    }

    #[test]
    fn restart_process_relaunches_harmless_child_and_cleans_up() {
        let child = ChildTreeGuard::spawn();
        let pid = child.id();
        thread::sleep(Duration::from_millis(120));

        let new_pid = restart_process(pid, None)
            .expect("restart_process must succeed on owned child")
            .expect("CreateProcessW must return new PID");
        assert_ne!(new_pid, pid);

        thread::sleep(Duration::from_millis(100));
        let _ = kill_process_tree(new_pid);
        drop(child);
    }
}
