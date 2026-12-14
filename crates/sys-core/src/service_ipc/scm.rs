use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tracing::warn;
use windows_sys::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS,
    ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE, GetLastError,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
    SERVICE_ERROR_NORMAL, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedScHandle;
use crate::win32::privilege::normalize_shell_exe_path;
use crate::win32::strings::to_wide_null;

use super::*;

// ============================================================================
// Windows Service Control Manager (SCM) Lifecycle Manager for `rustmgr-svc`
// ============================================================================

/// Runtime installation and execution state of the optional `rustmgr-svc` helper service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServiceState {
    /// Service is not registered in the Windows Service Control Manager.
    NotInstalled,
    /// Service is installed and currently stopped.
    Stopped,
    /// Service is transitioning to `Running`.
    StartPending,
    /// Service is transitioning to `Stopped`.
    StopPending,
    /// Service is actively running.
    Running,
    /// Unrecognized or paused SCM state code.
    Unknown(u32),
}

impl ServiceState {
    /// Maps a raw Win32 `SERVICE_STATUS_PROCESS::dwCurrentState` value to [`ServiceState`].
    #[must_use]
    pub const fn from_win32(raw: u32) -> Self {
        match raw {
            SERVICE_STOPPED => Self::Stopped,
            SERVICE_START_PENDING => Self::StartPending,
            SERVICE_STOP_PENDING => Self::StopPending,
            SERVICE_RUNNING => Self::Running,
            other => Self::Unknown(other),
        }
    }

    /// Returns `true` if the service is registered in SCM.
    #[must_use]
    pub const fn is_installed(self) -> bool {
        !matches!(self, Self::NotInstalled)
    }

    /// Returns `true` if the service is currently in [`ServiceState::Running`].
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Combined SCM status and sibling binary discovery snapshot for `rustmgr-svc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceInfo {
    /// Current SCM state (readable by non-elevated users via `SERVICE_QUERY_STATUS`).
    pub state: ServiceState,
    /// `true` if the sibling `rustmgr-svc.exe` binary exists on disk next to `rustmgr.exe`.
    pub binary_present: bool,
    /// Expected normalized path to the sibling `rustmgr-svc.exe` binary, if resolvable.
    pub binary_path: Option<PathBuf>,
}

/// Computes the sibling `rustmgr-svc.exe` path residing in the same directory as `current_exe`.
///
/// Strips any Win32 verbatim `\\?\` prefix so the resulting path is safe for SCM registration
/// and display. Returns `None` if `current_exe` has no non-empty parent directory.
#[must_use]
pub fn helper_service_exe_path(current_exe: &Path) -> Option<PathBuf> {
    let normalized = normalize_shell_exe_path(current_exe);
    let parent = normalized.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    Some(parent.join(SERVICE_BINARY_NAME))
}

/// Queries the current SCM state of [`SERVICE_NAME`].
///
/// Uses `SC_MANAGER_CONNECT` and `SERVICE_QUERY_STATUS` so non-elevated standard users can
/// query service status without requiring Administrator privileges.
pub fn query_service_state() -> Result<ServiceState> {
    // SAFETY: Standard read-only SCM connection handle.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(SC_MANAGER_CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens `rustmgr-svc` with minimal `SERVICE_QUERY_STATUS` rights.
    let raw_svc = unsafe { OpenServiceW(scm.raw(), wide_name.as_ptr(), SERVICE_QUERY_STATUS) };
    let Some(svc) = OwnedScHandle::new(raw_svc) else {
        // SAFETY: Reads immediate error after `OpenServiceW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(ServiceState::NotInstalled);
        }
        return Err(SysError::from_win32(
            err,
            format!("OpenServiceW('{SERVICE_NAME}', QUERY_STATUS)"),
        ));
    };

    let ssp = query_service_status_process(&svc)?;
    Ok(ServiceState::from_win32(ssp.dwCurrentState))
}

/// Queries both the SCM status of `rustmgr-svc` and whether the sibling `rustmgr-svc.exe`
/// binary exists alongside `current_exe`.
///
/// Never requires elevation and never panics.
#[must_use]
pub fn query_service_info(current_exe: &Path) -> ServiceInfo {
    let binary_path = helper_service_exe_path(current_exe);
    let binary_present = binary_path.as_deref().is_some_and(Path::is_file);
    let state = match query_service_state() {
        Ok(state) => state,
        Err(err) => {
            warn!(error = %err, "failed to query rustmgr-svc SCM state");
            ServiceState::Unknown(0)
        }
    };
    ServiceInfo {
        state,
        binary_present,
        binary_path,
    }
}

/// Installs (or updates the configuration of) `rustmgr-svc` pointing to `service_exe`,
/// sets its description, starts it, and waits up to 8 seconds for `SERVICE_RUNNING`.
///
/// Requires Administrator privileges.
pub fn install_and_start_service(service_exe: &Path) -> Result<()> {
    let canonical = validate_service_executable(service_exe)?;
    let bin_path_cmd = format!("\"{}\"", canonical.display());
    let wide_name = to_wide_null(SERVICE_NAME);
    let wide_display = to_wide_null(SERVICE_DISPLAY_NAME);
    let wide_bin = to_wide_null(&bin_path_cmd);

    // SAFETY: Opens SCM for service creation/configuration (requires elevation).
    let raw_scm = unsafe {
        OpenSCManagerW(
            null(),
            null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        )
    };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CREATE_SERVICE)"))?;

    // SAFETY: All string pointers are valid NUL-terminated UTF-16 slices. Passing NULL for
    // `lpServiceStartName` installs under `NT AUTHORITY\LocalSystem`.
    let raw_svc = unsafe {
        CreateServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            wide_display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            wide_bin.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
        )
    };

    let svc = if let Some(handle) = OwnedScHandle::new(raw_svc) {
        handle
    } else {
        // SAFETY: Reads immediate Win32 error after `CreateServiceW`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_EXISTS {
            return Err(SysError::from_win32(
                err,
                format!("CreateServiceW('{SERVICE_NAME}')"),
            ));
        }

        // Service already exists: open it, update binary path + auto-start config, and ensure started.
        // SAFETY: Opens existing service for config update, start, and status polling.
        let existing_raw = unsafe {
            OpenServiceW(
                scm.raw(),
                wide_name.as_ptr(),
                SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_QUERY_STATUS,
            )
        };
        let existing = OwnedScHandle::new(existing_raw).ok_or_else(|| {
            SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', CHANGE_CONFIG)"))
        })?;

        // SAFETY: Valid owned service handle and NUL-terminated UTF-16 binary/display strings.
        let changed = unsafe {
            ChangeServiceConfigW(
                existing.raw(),
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                wide_bin.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                wide_display.as_ptr(),
            )
        };
        if changed == 0 {
            return Err(SysError::last_win32(format!(
                "ChangeServiceConfigW('{SERVICE_NAME}')"
            )));
        }
        existing
    };

    set_service_description(&svc, SERVICE_DESCRIPTION);
    start_and_wait_running(&svc)
}

/// Starts the installed `rustmgr-svc` helper service and waits up to 8 seconds for it to reach
/// `SERVICE_RUNNING`. Succeeds idempotently if already running.
///
/// Requires Administrator privileges.
pub fn start_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service with start + status query access.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_START | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedScHandle::new(raw_svc)
        .ok_or_else(|| SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', START)")))?;

    start_and_wait_running(&svc)
}

/// Gracefully stops the `rustmgr-svc` helper service and waits up to 5 seconds for
/// `SERVICE_STOPPED`. Succeeds idempotently if already stopped.
///
/// Requires Administrator privileges.
pub fn stop_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service with stop + status query access.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedScHandle::new(raw_svc)
        .ok_or_else(|| SysError::last_win32(format!("OpenServiceW('{SERVICE_NAME}', STOP)")))?;

    stop_and_wait_stopped(&svc)
}

/// Stops `rustmgr-svc` gracefully (waiting up to 5 seconds) and deletes its SCM registration.
///
/// Succeeds idempotently if the service is already uninstalled or marked for deletion.
/// Requires Administrator privileges.
pub fn uninstall_service() -> Result<()> {
    // SAFETY: Standard SCM connection.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    let scm = OwnedScHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opens service for stop, status query, and deletion.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide_name.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE,
        )
    };
    let Some(svc) = OwnedScHandle::new(raw_svc) else {
        // SAFETY: Reads immediate error after `OpenServiceW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(SysError::from_win32(
            err,
            format!("OpenServiceW('{SERVICE_NAME}', DELETE)"),
        ));
    };

    // Best-effort graceful stop before deleting so SCM removes the service immediately instead
    // of deferring until reboot.
    if let Err(err) = stop_and_wait_stopped(&svc) {
        warn!(error = %err, "graceful stop before uninstall did not complete cleanly; proceeding with DeleteService");
    }

    // SAFETY: `svc` is an owned valid handle opened with `DELETE`.
    if unsafe { DeleteService(svc.raw()) } == 0 {
        // SAFETY: Reads immediate error after `DeleteService`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_MARKED_FOR_DELETE {
            return Err(SysError::from_win32(
                err,
                format!("DeleteService('{SERVICE_NAME}')"),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_service_executable(service_exe: &Path) -> Result<PathBuf> {
    if !service_exe.is_file() {
        return Err(SysError::NotFound {
            context: format!("helper service binary '{}'", service_exe.display()),
        });
    }
    let is_exe = service_exe
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(SysError::InvalidInput(format!(
            "helper service path '{}' must be an .exe binary",
            service_exe.display()
        )));
    }
    let canonical = std::fs::canonicalize(service_exe)?;
    let normalized = normalize_shell_exe_path(&canonical);
    let lossy = normalized.to_string_lossy();
    if lossy.contains('"') || lossy.contains('\0') {
        return Err(SysError::InvalidInput(format!(
            "helper service path '{}' contains disallowed characters",
            normalized.display()
        )));
    }
    Ok(normalized)
}

pub(super) fn set_service_description(svc: &OwnedScHandle, description: &str) {
    let mut wide_desc = to_wide_null(description);
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: wide_desc.as_mut_ptr(),
    };
    // SAFETY: `desc` points to `wide_desc`, valid NUL-terminated UTF-16 for the duration of the call.
    let ok = unsafe {
        ChangeServiceConfig2W(
            svc.raw(),
            SERVICE_CONFIG_DESCRIPTION,
            (&desc as *const SERVICE_DESCRIPTIONW).cast::<c_void>(),
        )
    };
    if ok == 0 {
        warn!(
            code = unsafe { GetLastError() },
            "ChangeServiceConfig2W(SERVICE_CONFIG_DESCRIPTION) failed"
        );
    }
}

pub(super) fn query_service_status_process(svc: &OwnedScHandle) -> Result<SERVICE_STATUS_PROCESS> {
    // SAFETY: Zero-initialization is valid for `SERVICE_STATUS_PROCESS`.
    let mut ssp: SERVICE_STATUS_PROCESS = unsafe { zeroed() };
    let mut needed = 0u32;
    // SAFETY: `ssp` has exact size `size_of::<SERVICE_STATUS_PROCESS>()`.
    let ok = unsafe {
        QueryServiceStatusEx(
            svc.raw(),
            SC_STATUS_PROCESS_INFO,
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "QueryServiceStatusEx('{SERVICE_NAME}')"
        )));
    }
    Ok(ssp)
}

pub(super) fn start_and_wait_running(svc: &OwnedScHandle) -> Result<()> {
    // SAFETY: Valid owned service handle with `SERVICE_START`.
    if unsafe { StartServiceW(svc.raw(), 0, null()) } == 0 {
        // SAFETY: Reads immediate error after `StartServiceW`.
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(SysError::from_win32(
                err,
                format!("StartServiceW('{SERVICE_NAME}')"),
            ));
        }
    }

    let deadline = Instant::now() + SERVICE_START_WAIT_TIMEOUT;
    loop {
        let ssp = query_service_status_process(svc)?;
        match ssp.dwCurrentState {
            SERVICE_RUNNING => return Ok(()),
            SERVICE_STOPPED => {
                return Err(SysError::Service {
                    name: SERVICE_NAME.to_string(),
                    code: ssp.dwWin32ExitCode,
                    context: format!(
                        "service exited during startup (win32_exit={}, service_exit={})",
                        ssp.dwWin32ExitCode, ssp.dwServiceSpecificExitCode
                    ),
                });
            }
            _ => {
                if Instant::now() >= deadline {
                    return Err(SysError::Timeout {
                        context: format!(
                            "waiting for '{SERVICE_NAME}' to reach SERVICE_RUNNING (last state={})",
                            ssp.dwCurrentState
                        ),
                    });
                }
                std::thread::sleep(SERVICE_POLL_INTERVAL);
            }
        }
    }
}

pub(super) fn stop_and_wait_stopped(svc: &OwnedScHandle) -> Result<()> {
    // SAFETY: Zero-initialization is valid for `SERVICE_STATUS`.
    let mut status: SERVICE_STATUS = unsafe { zeroed() };
    // SAFETY: Valid owned service handle with `SERVICE_STOP`.
    if unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } == 0 {
        // SAFETY: Reads immediate error after `ControlService`.
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_NOT_ACTIVE {
            return Ok(());
        }
        return Err(SysError::from_win32(
            err,
            format!("ControlService(STOP, '{SERVICE_NAME}')"),
        ));
    }

    let deadline = Instant::now() + SERVICE_STOP_WAIT_TIMEOUT;
    loop {
        let ssp = query_service_status_process(svc)?;
        if ssp.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(SysError::Timeout {
                context: format!(
                    "waiting for '{SERVICE_NAME}' to reach SERVICE_STOPPED (last state={})",
                    ssp.dwCurrentState
                ),
            });
        }
        std::thread::sleep(SERVICE_POLL_INTERVAL);
    }
}
