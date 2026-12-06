//! Windows Service Control Manager (SCM) dispatcher, lifecycle state transitions,
//! and console Ctrl-C shutdown bridge for `rustmgr-svc`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use sys_core::error::{Result, SysError};
use sys_core::win32::handle::OwnedHandle;
use sys_core::win32::strings::to_wide_null;
use tracing::{error, info, warn};
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_SERVICE_SPECIFIC_ERROR, GetLastError, HANDLE, NO_ERROR,
};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows_sys::core::BOOL;

/// Thread-safe cooperative shutdown signal backed by an atomic flag and a manual-reset
/// Win32 Event handle for immediate overlapped I/O cancellation (`WaitForMultipleObjects`).
pub struct ShutdownSignal {
    requested: AtomicBool,
    event: OwnedHandle,
}

impl ShutdownSignal {
    /// Creates a new non-signaled [`ShutdownSignal`].
    pub fn new() -> Result<Arc<Self>> {
        // SAFETY: Unnamed manual-reset event, initially non-signaled.
        let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
        let event = OwnedHandle::new(raw).ok_or_else(|| SysError::last_win32("CreateEventW"))?;
        Ok(Arc::new(Self {
            requested: AtomicBool::new(false),
            event,
        }))
    }

    /// Returns `true` once shutdown has been triggered.
    #[must_use]
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    /// Signals shutdown and wakes any thread waiting on [`Self::event_handle`].
    pub fn trigger(&self) {
        self.requested.store(true, Ordering::SeqCst);
        // SAFETY: `self.event` is a valid owned manual-reset Win32 Event handle.
        unsafe {
            SetEvent(self.event.raw());
        }
    }

    /// Returns the raw manual-reset Win32 Event handle for `WaitForMultipleObjects`.
    #[must_use]
    pub fn event_handle(&self) -> HANDLE {
        self.event.raw()
    }
}

/// Callback interface executed by [`run_as_windows_service`] after SCM registration.
///
/// The runner is invoked with:
/// - `shutdown`: triggered on `SERVICE_CONTROL_STOP` / `SERVICE_CONTROL_SHUTDOWN`
/// - `on_ready`: must be called once the Named Pipe server is bound and ready to accept clients,
///   transitioning the service from `SERVICE_START_PENDING` to `SERVICE_RUNNING`.
pub type ServiceRunner =
    Box<dyn FnOnce(Arc<ShutdownSignal>, Box<dyn FnOnce()>) -> Result<()> + Send>;

/// Wrapper storing the raw SCM status handle as `usize` so it can be shared across threads cleanly.
#[derive(Clone, Copy)]
struct ScmStatusState {
    handle_addr: usize,
    status: SERVICE_STATUS,
}

impl ScmStatusState {
    fn new(handle: SERVICE_STATUS_HANDLE) -> Self {
        Self {
            handle_addr: handle as usize,
            status: build_service_status(SERVICE_START_PENDING, 0, 1, 5_000, NO_ERROR, 0),
        }
    }

    fn report(&mut self, status: SERVICE_STATUS) {
        self.status = status;
        if self.handle_addr != 0 {
            // SAFETY: `handle_addr` was registered by `RegisterServiceCtrlHandlerExW` for this
            // process lifetime and `self.status` is a valid `SERVICE_STATUS` struct.
            let ok = unsafe {
                SetServiceStatus(self.handle_addr as SERVICE_STATUS_HANDLE, &self.status)
            };
            if ok == 0 {
                // SAFETY: Immediate Win32 error code lookup.
                let err = unsafe { GetLastError() };
                warn!(code = err, "SetServiceStatus failed");
            }
        }
    }

    fn report_current(&self) {
        if self.handle_addr != 0 {
            // SAFETY: Valid `SERVICE_STATUS_HANDLE` and `SERVICE_STATUS`.
            unsafe {
                let _ = SetServiceStatus(self.handle_addr as SERVICE_STATUS_HANDLE, &self.status);
            }
        }
    }
}

struct ScmDispatchContext {
    service_name: String,
    runner: Mutex<Option<ServiceRunner>>,
    shutdown: Mutex<Option<Arc<ShutdownSignal>>>,
    status_state: Mutex<Option<ScmStatusState>>,
}

static SCM_CONTEXT: OnceLock<ScmDispatchContext> = OnceLock::new();
static CONSOLE_SHUTDOWN: Mutex<Option<Arc<ShutdownSignal>>> = Mutex::new(None);

/// Builds a `SERVICE_STATUS` struct for a `SERVICE_WIN32_OWN_PROCESS` service.
#[must_use]
pub fn build_service_status(
    current_state: u32,
    controls_accepted: u32,
    check_point: u32,
    wait_hint_ms: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
) -> SERVICE_STATUS {
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: current_state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: win32_exit_code,
        dwServiceSpecificExitCode: service_specific_exit_code,
        dwCheckPoint: check_point,
        dwWaitHint: wait_hint_ms,
    }
}

/// Outcome of attempting to connect to the Windows Service Control Manager dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScmRunOutcome {
    /// Service started, ran, and stopped cleanly under SCM control.
    Completed,
    /// Binary was launched outside SCM (e.g. directly from a terminal); caller may advise `--console`.
    NotLaunchedByScm,
}

/// Connects to the Windows Service Control Manager via `StartServiceCtrlDispatcherW` and runs
/// `runner` inside `ServiceMain`.
///
/// Properly transitions `SERVICE_START_PENDING` -> `SERVICE_RUNNING` -> `SERVICE_STOP_PENDING`
/// -> `SERVICE_STOPPED`.
pub fn run_as_windows_service(service_name: &str, runner: ServiceRunner) -> Result<ScmRunOutcome> {
    let ctx = ScmDispatchContext {
        service_name: service_name.to_string(),
        runner: Mutex::new(Some(runner)),
        shutdown: Mutex::new(None),
        status_state: Mutex::new(None),
    };
    if SCM_CONTEXT.set(ctx).is_err() {
        return Err(SysError::InvalidInput(
            "SCM dispatcher can only be started once per process".to_string(),
        ));
    }

    let mut wide_name = to_wide_null(service_name);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: wide_name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];

    // SAFETY: `table` is null-terminated and `wide_name` remains alive until
    // `StartServiceCtrlDispatcherW` returns after the service stops.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok != 0 {
        return Ok(ScmRunOutcome::Completed);
    }

    // SAFETY: Reads immediate error from `StartServiceCtrlDispatcherW`.
    let err = unsafe { GetLastError() };
    if err == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
        return Ok(ScmRunOutcome::NotLaunchedByScm);
    }
    Err(SysError::from_win32(err, "StartServiceCtrlDispatcherW"))
}

/// Installs a Win32 console Ctrl-C / Break / Close handler that triggers `shutdown`.
///
/// Returns an RAII guard that removes the console handler on drop.
pub fn install_console_ctrl_handler(shutdown: Arc<ShutdownSignal>) -> Result<ConsoleHandlerGuard> {
    *CONSOLE_SHUTDOWN.lock() = Some(shutdown);
    // SAFETY: `console_ctrl_handler` has the exact Win32 `PHANDLER_ROUTINE` ABI.
    let ok = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), 1) };
    if ok == 0 {
        *CONSOLE_SHUTDOWN.lock() = None;
        return Err(SysError::last_win32("SetConsoleCtrlHandler(add)"));
    }
    Ok(ConsoleHandlerGuard { active: true })
}

/// RAII guard unregistering the console Ctrl-C handler on drop.
pub struct ConsoleHandlerGuard {
    active: bool,
}

impl Drop for ConsoleHandlerGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Matches registration in `install_console_ctrl_handler`.
            unsafe {
                let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 0);
            }
            *CONSOLE_SHUTDOWN.lock() = None;
            self.active = false;
        }
    }
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT => {
            if let Some(signal) = CONSOLE_SHUTDOWN.lock().as_ref() {
                signal.trigger();
            }
            1
        }
        _ => 0,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let Some(ctx) = SCM_CONTEXT.get() else {
        return;
    };

    let wide_name = to_wide_null(&ctx.service_name);
    // SAFETY: `wide_name` is NUL-terminated; `service_ctrl_handler` matches `LPHANDLER_FUNCTION_EX`.
    let status_handle = unsafe {
        RegisterServiceCtrlHandlerExW(wide_name.as_ptr(), Some(service_ctrl_handler), null_mut())
    };
    if status_handle.is_null() {
        // SAFETY: Reads immediate error from `RegisterServiceCtrlHandlerExW`.
        let err = unsafe { GetLastError() };
        error!(code = err, "RegisterServiceCtrlHandlerExW failed");
        return;
    }

    {
        let mut state = ScmStatusState::new(status_handle);
        state.report(build_service_status(
            SERVICE_START_PENDING,
            0,
            1,
            5_000,
            NO_ERROR,
            0,
        ));
        *ctx.status_state.lock() = Some(state);
    }

    let shutdown = match ShutdownSignal::new() {
        Ok(sig) => sig,
        Err(err) => {
            error!(error = %err, "failed to create SCM shutdown event");
            report_service_stopped(ctx, ERROR_SERVICE_SPECIFIC_ERROR, 1);
            return;
        }
    };
    *ctx.shutdown.lock() = Some(Arc::clone(&shutdown));

    let Some(runner) = ctx.runner.lock().take() else {
        report_service_stopped(ctx, ERROR_SERVICE_SPECIFIC_ERROR, 2);
        return;
    };

    let on_ready = Box::new(move || {
        if let Some(state) = ctx.status_state.lock().as_mut() {
            state.report(build_service_status(
                SERVICE_RUNNING,
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                0,
                0,
                NO_ERROR,
                0,
            ));
        }
        info!("rustmgr-svc entered SERVICE_RUNNING");
    });

    let outcome = runner(shutdown, on_ready);
    match outcome {
        Ok(()) => {
            info!("rustmgr-svc stopped cleanly");
            report_service_stopped(ctx, NO_ERROR, 0);
        }
        Err(err) => {
            error!(error = %err, "rustmgr-svc exited with error");
            report_service_stopped(ctx, ERROR_SERVICE_SPECIFIC_ERROR, 3);
        }
    }
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    let Some(ctx) = SCM_CONTEXT.get() else {
        return NO_ERROR;
    };

    match control {
        SERVICE_CONTROL_INTERROGATE => {
            if let Some(state) = ctx.status_state.lock().as_ref() {
                state.report_current();
            }
            NO_ERROR
        }
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(state) = ctx.status_state.lock().as_mut() {
                state.report(build_service_status(
                    SERVICE_STOP_PENDING,
                    0,
                    1,
                    3_000,
                    NO_ERROR,
                    0,
                ));
            }
            if let Some(shutdown) = ctx.shutdown.lock().as_ref() {
                shutdown.trigger();
            }
            NO_ERROR
        }
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

fn report_service_stopped(ctx: &ScmDispatchContext, win32_exit: u32, specific_exit: u32) {
    if let Some(state) = ctx.status_state.lock().as_mut() {
        state.report(build_service_status(
            SERVICE_STOPPED,
            0,
            0,
            0,
            win32_exit,
            specific_exit,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[test]
    fn shutdown_signal_transitions_and_signals_win32_event() {
        let signal = ShutdownSignal::new().expect("CreateEventW must succeed");
        assert!(!signal.is_requested());

        // Initially non-signaled.
        // SAFETY: Valid owned manual-reset event handle.
        let initial = unsafe { WaitForSingleObject(signal.event_handle(), 0) };
        assert_eq!(initial, WAIT_TIMEOUT);

        signal.trigger();
        assert!(signal.is_requested());

        // Now signaled and stays signaled (manual-reset).
        // SAFETY: Valid owned manual-reset event handle.
        let after = unsafe { WaitForSingleObject(signal.event_handle(), 0) };
        assert_eq!(after, WAIT_OBJECT_0);
        let repeated = unsafe { WaitForSingleObject(signal.event_handle(), 0) };
        assert_eq!(repeated, WAIT_OBJECT_0);
    }

    #[test]
    fn service_status_builder_populates_expected_transitions() {
        let start_pending = build_service_status(SERVICE_START_PENDING, 0, 1, 5_000, NO_ERROR, 0);
        assert_eq!(start_pending.dwServiceType, SERVICE_WIN32_OWN_PROCESS);
        assert_eq!(start_pending.dwCurrentState, SERVICE_START_PENDING);
        assert_eq!(start_pending.dwControlsAccepted, 0);
        assert_eq!(start_pending.dwCheckPoint, 1);
        assert_eq!(start_pending.dwWaitHint, 5_000);

        let running = build_service_status(
            SERVICE_RUNNING,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            0,
            0,
            NO_ERROR,
            0,
        );
        assert_eq!(running.dwCurrentState, SERVICE_RUNNING);
        assert_eq!(
            running.dwControlsAccepted,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        );

        let stopped = build_service_status(SERVICE_STOPPED, 0, 0, 0, NO_ERROR, 0);
        assert_eq!(stopped.dwCurrentState, SERVICE_STOPPED);
        assert_eq!(stopped.dwWin32ExitCode, NO_ERROR);
    }
}
