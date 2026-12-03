//! Windows Services enumeration and lifecycle control (Start / Stop / Restart)
//! via the Win32 Service Control Manager (`advapi32.dll`).

use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GetLastError};
use windows_sys::Win32::System::Services::{
    ControlService, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatusEx,
    SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_AUTO_START,
    SERVICE_BOOT_START, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DISABLED,
    SERVICE_PAUSED, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_SYSTEM_START, SERVICE_WIN32, StartServiceW,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedServiceHandle;
use crate::win32::strings::{from_wide_ptr, to_wide_null};

/// Current runtime state of a Windows Service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ServiceState {
    Running,
    StartPending,
    StopPending,
    Paused,
    Stopped,
    Unknown,
}

/// Configured Windows Service startup type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ServiceStartType {
    Automatic,
    Manual,
    Disabled,
    BootOrSystem,
    Unknown,
}

/// Snapshot record of a single Windows Service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub name: String,
    pub display_name: String,
    pub pid: Option<u32>,
    pub state: ServiceState,
    pub start_type: ServiceStartType,
}

/// Enumerates all Win32 services via `EnumServicesStatusExW(SC_ENUM_PROCESS_INFO)`.
pub fn enumerate_services() -> Result<Vec<ServiceInfo>> {
    // SAFETY: Standard read-only SCM handle for enumerating services.
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE) };
    let scm = OwnedServiceHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(ENUMERATE_SERVICE)"))?;

    let mut bytes_needed = 0u32;
    let mut services_returned = 0u32;
    let mut resume_handle = 0u32;

    // Sizing call.
    // SAFETY: Null buffer queries required byte count.
    let ok = unsafe {
        EnumServicesStatusExW(
            scm.raw(),
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            null_mut(),
            0,
            &mut bytes_needed,
            &mut services_returned,
            &mut resume_handle,
            null(),
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_MORE_DATA && err != ERROR_INSUFFICIENT_BUFFER {
            return Err(SysError::from_win32(err, "EnumServicesStatusExW(size)"));
        }
    }
    if bytes_needed == 0 {
        return Ok(Vec::new());
    }

    let mut buf = vec![0u8; bytes_needed as usize + 4096];
    resume_handle = 0;
    // SAFETY: `buf` has size >= `bytes_needed`.
    let ok = unsafe {
        EnumServicesStatusExW(
            scm.raw(),
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut bytes_needed,
            &mut services_returned,
            &mut resume_handle,
            null(),
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32("EnumServicesStatusExW"));
    }

    let items_ptr = buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
    let mut config_scratch = vec![0u8; 4096];
    let mut out = Vec::with_capacity(services_returned as usize);

    for i in 0..(services_returned as usize) {
        // SAFETY: `services_returned` records were written into `buf` by Windows.
        let rec = unsafe { &*items_ptr.add(i) };
        // SAFETY: String pointers point into `buf` and are NUL-terminated UTF-16.
        let name = unsafe { from_wide_ptr(rec.lpServiceName) };
        let display_name = unsafe { from_wide_ptr(rec.lpDisplayName) };
        let raw_pid = rec.ServiceStatusProcess.dwProcessId;
        let pid = (raw_pid != 0).then_some(raw_pid);
        let state = map_service_state(rec.ServiceStatusProcess.dwCurrentState);
        let start_type = query_service_start_type(scm.raw(), &name, &mut config_scratch);

        out.push(ServiceInfo {
            name,
            display_name,
            pid,
            state,
            start_type,
        });
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    Ok(out)
}

/// Starts a stopped Windows service by its short service name.
pub fn start_service(service_name: &str) -> Result<()> {
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), 0x0001) }; // SC_MANAGER_CONNECT
    let scm = OwnedServiceHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide = to_wide_null(service_name);
    // SAFETY: Standard SCM open with `SERVICE_START`.
    let raw_svc = unsafe { OpenServiceW(scm.raw(), wide.as_ptr(), SERVICE_START) };
    let svc = OwnedServiceHandle::new(raw_svc).ok_or_else(|| {
        SysError::last_win32(format!("OpenServiceW('{service_name}', SERVICE_START)"))
    })?;

    // SAFETY: Valid owned service handle.
    if unsafe { StartServiceW(svc.raw(), 0, null()) } == 0 {
        return Err(SysError::last_win32(format!(
            "StartServiceW('{service_name}')"
        )));
    }
    Ok(())
}

/// Stops a running Windows service by its short service name.
pub fn stop_service(service_name: &str) -> Result<()> {
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), 0x0001) }; // SC_MANAGER_CONNECT
    let scm = OwnedServiceHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide = to_wide_null(service_name);
    // SAFETY: Standard SCM open with `SERVICE_STOP | SERVICE_QUERY_STATUS`.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedServiceHandle::new(raw_svc).ok_or_else(|| {
        SysError::last_win32(format!("OpenServiceW('{service_name}', SERVICE_STOP)"))
    })?;

    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: Valid owned service handle and output `SERVICE_STATUS`.
    if unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } == 0 {
        return Err(SysError::last_win32(format!(
            "ControlService(STOP, '{service_name}')"
        )));
    }
    Ok(())
}

/// Stops and then restarts a Windows service (waiting up to 5 seconds for clean stop).
pub fn restart_service(service_name: &str) -> Result<()> {
    let raw_scm = unsafe { OpenSCManagerW(null(), null(), 0x0001) }; // SC_MANAGER_CONNECT
    let scm = OwnedServiceHandle::new(raw_scm)
        .ok_or_else(|| SysError::last_win32("OpenSCManagerW(CONNECT)"))?;

    let wide = to_wide_null(service_name);
    // SAFETY: Opens service for stop, status query, and start.
    let raw_svc = unsafe {
        OpenServiceW(
            scm.raw(),
            wide.as_ptr(),
            SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS,
        )
    };
    let svc = OwnedServiceHandle::new(raw_svc)
        .ok_or_else(|| SysError::last_win32(format!("OpenServiceW('{service_name}', RESTART)")))?;

    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    let _ = unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) };

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let mut ssp: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
        let mut needed = 0u32;
        let ok = unsafe {
            QueryServiceStatusEx(
                svc.raw(),
                SC_STATUS_PROCESS_INFO,
                (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
                std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            )
        };
        if ok != 0 && ssp.dwCurrentState == SERVICE_STOPPED {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    if unsafe { StartServiceW(svc.raw(), 0, null()) } == 0 {
        return Err(SysError::last_win32(format!(
            "StartServiceW(restart '{service_name}')"
        )));
    }
    Ok(())
}

fn query_service_start_type(
    scm: windows_sys::Win32::System::Services::SC_HANDLE,
    name: &str,
    scratch: &mut Vec<u8>,
) -> ServiceStartType {
    let wide = to_wide_null(name);
    // SAFETY: Read-only config query handle.
    let raw_svc = unsafe { OpenServiceW(scm, wide.as_ptr(), SERVICE_QUERY_CONFIG) };
    let Some(svc) = OwnedServiceHandle::new(raw_svc) else {
        return ServiceStartType::Unknown;
    };

    let mut needed = 0u32;
    // SAFETY: Queries config into reusable scratch buffer.
    let mut ok = unsafe {
        QueryServiceConfigW(
            svc.raw(),
            scratch.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
            scratch.len() as u32,
            &mut needed,
        )
    };
    if ok == 0 && (needed as usize) > scratch.len() && (needed as usize) <= 64 * 1024 {
        scratch.resize(needed as usize, 0);
        ok = unsafe {
            QueryServiceConfigW(
                svc.raw(),
                scratch.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
                scratch.len() as u32,
                &mut needed,
            )
        };
    }
    if ok == 0 || scratch.len() < std::mem::size_of::<QUERY_SERVICE_CONFIGW>() {
        return ServiceStartType::Unknown;
    }

    // SAFETY: `scratch` holds a populated `QUERY_SERVICE_CONFIGW`.
    let cfg = unsafe { &*(scratch.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
    match cfg.dwStartType {
        SERVICE_AUTO_START => ServiceStartType::Automatic,
        SERVICE_DEMAND_START => ServiceStartType::Manual,
        SERVICE_DISABLED => ServiceStartType::Disabled,
        SERVICE_BOOT_START | SERVICE_SYSTEM_START => ServiceStartType::BootOrSystem,
        _ => ServiceStartType::Unknown,
    }
}

const fn map_service_state(raw: u32) -> ServiceState {
    match raw {
        SERVICE_RUNNING => ServiceState::Running,
        SERVICE_STOPPED => ServiceState::Stopped,
        SERVICE_PAUSED => ServiceState::Paused,
        SERVICE_START_PENDING => ServiceState::StartPending,
        SERVICE_STOP_PENDING => ServiceState::StopPending,
        _ => ServiceState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_live_windows_services() {
        let services = enumerate_services().expect("SCM enumeration must succeed");
        assert!(
            services.len() > 20,
            "expected >20 Windows services, got {}",
            services.len()
        );
        assert!(
            services.iter().any(|s| s.state == ServiceState::Running),
            "expected at least one running Windows service"
        );
    }
}
