use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};

use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, GetLastError, S_FALSE, S_OK, WAIT_FAILED,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    DebugActiveProcessStop, DebugSetProcessKillOnExit,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW, WaitForInputIdle,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::error::{Result, SysError};
use crate::failover::{default_crash_log_dir, write_crash_log};
use crate::service_ipc::{DEFAULT_NATIVE_TASKMGR_WINDOW_MS, ServiceClient};
use crate::win32::handle::OwnedHandle;
use crate::win32::privilege::{ElevationOutcome, is_elevated, relaunch_current_exe_elevated};
use crate::win32::strings::to_wide_null;

use super::registry::*;
use super::*;

/// RAII guard that snapshots the current IFEO `Debugger` value, removes it temporarily,
/// and ALWAYS restores the exact snapshotted value on [`Drop`] (even across panics or errors).
#[derive(Debug)]
pub struct IfeoUnhookGuard {
    saved_debugger: Option<String>,
    restored: bool,
}

impl IfeoUnhookGuard {
    /// Snapshots and temporarily removes the IFEO `Debugger` value if present.
    ///
    /// If IFEO is not currently active, succeeds as a no-op guard (`was_hooked() == false`).
    pub fn acquire() -> Result<Self> {
        let Some(existing) = read_ifeo_debugger()? else {
            return Ok(Self {
                saved_debugger: None,
                restored: true,
            });
        };
        let removed = delete_debugger_value_only()?;
        if !removed {
            return Ok(Self {
                saved_debugger: None,
                restored: true,
            });
        }
        Ok(Self {
            saved_debugger: Some(existing),
            restored: false,
        })
    }

    /// Returns `true` if a `Debugger` value was temporarily unhooked by this guard.
    #[must_use]
    pub const fn was_hooked(&self) -> bool {
        self.saved_debugger.is_some()
    }

    /// Returns the snapshotted `Debugger` string that will be restored.
    #[must_use]
    pub fn saved_debugger(&self) -> Option<&str> {
        self.saved_debugger.as_deref()
    }

    /// Restores the snapshotted `Debugger` value immediately (idempotent).
    pub fn restore_now(&mut self) -> Result<()> {
        if self.restored {
            return Ok(());
        }
        if let Some(ref raw) = self.saved_debugger {
            restore_ifeo_debugger(raw)?;
        }
        self.restored = true;
        Ok(())
    }
}

impl Drop for IfeoUnhookGuard {
    fn drop(&mut self) {
        if !self.restored
            && let Some(ref raw) = self.saved_debugger
        {
            if let Err(err) = restore_ifeo_debugger(raw) {
                warn!(error = %err, "IfeoUnhookGuard failed to restore IFEO Debugger on drop");
            }
            self.restored = true;
        }
    }
}

/// RAII guard pairing `BeginNativeTaskmgrLaunch` with guaranteed `EndNativeTaskmgrLaunch` on drop.
pub(super) struct RemoteUnhookGuard {
    client: ServiceClient,
    token: u64,
    released: bool,
}

impl RemoteUnhookGuard {
    fn release_now(&mut self) {
        if !self.released {
            let _ = self.client.end_native_taskmgr_launch(self.token);
            self.released = true;
        }
    }
}

impl Drop for RemoteUnhookGuard {
    fn drop(&mut self) {
        self.release_now();
    }
}

/// Per-thread apartment COM guard required for reliable `ShellExecuteExW` calls.
pub(super) struct ComInitGuard {
    should_uninit: bool,
}

impl ComInitGuard {
    fn initialize() -> Self {
        // SAFETY: Standard per-thread STA COM initialization for ShellExecuteExW.
        let hr = unsafe {
            CoInitializeEx(
                null_mut(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired with a successful `CoInitializeEx` on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Spawns `%SystemRoot%\System32\Taskmgr.exe` via `ShellExecuteExW` (`"open"` verb),
/// preserving `Taskmgr.exe`'s native `<autoElevate>` and `uiAccess` manifest semantics.
pub(super) fn shell_execute_taskmgr(taskmgr_path: &Path, wait_for_spawn: bool) -> Result<()> {
    let _com = ComInitGuard::initialize();

    let verb = to_wide_null("open");
    let file = to_wide_null(taskmgr_path.as_os_str());
    let dir_wide = taskmgr_path.parent().map(|p| to_wide_null(p.as_os_str()));

    // SAFETY: Zero-initialization is valid for `SHELLEXECUTEINFOW`.
    let mut sei: SHELLEXECUTEINFOW = unsafe { zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpDirectory = dir_wide.as_ref().map_or(null(), |v| v.as_ptr());
    sei.nShow = SW_SHOWNORMAL;

    // SAFETY: `sei` is properly sized with valid NUL-terminated UTF-16 pointers.
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    let proc_handle = OwnedHandle::new(sei.hProcess);

    if ok == 0 {
        // SAFETY: Reads immediate error after `ShellExecuteExW`.
        let mut err = unsafe { GetLastError() };
        if err == 0 {
            let hinst = sei.hInstApp as usize;
            if hinst > 0 && hinst <= 32 {
                err = hinst as u32;
            }
        }
        return Err(SysError::from_win32(
            err,
            format!("ShellExecuteExW('{}')", taskmgr_path.display()),
        ));
    }

    if wait_for_spawn {
        if let Some(proc) = proc_handle {
            // SAFETY: `proc` is a valid owned process handle from `SEE_MASK_NOCLOSEPROCESS`.
            let wait_res = unsafe { WaitForInputIdle(proc.raw(), TASKMGR_INPUT_IDLE_WAIT_MS) };
            if wait_res == WAIT_FAILED {
                std::thread::sleep(TASKMGR_SPAWN_SETTLE_DELAY);
            }
        } else {
            // Shell handoff did not return a process handle; allow brief settle window so
            // `CreateProcessInternalW` clears the IFEO registry check before restoration.
            std::thread::sleep(TASKMGR_SPAWN_SETTLE_DELAY);
        }
    }

    Ok(())
}

/// Tier 2 IFEO bypass: spawns `Taskmgr.exe` with `DEBUG_ONLY_THIS_PROCESS` (which causes
/// Windows `CreateProcessInternalW` to skip the IFEO debugger redirect) and immediately
/// detaches with `DebugSetProcessKillOnExit(0)` + `DebugActiveProcessStop(pid)`.
pub(super) fn launch_taskmgr_debug_bypass(taskmgr_path: &Path) -> Result<()> {
    let wide_app = to_wide_null(taskmgr_path.as_os_str());
    let mut wide_cmd = to_wide_null(format!("\"{}\"", taskmgr_path.display()));
    // SAFETY: Plain Win32 structs; zero-initialization is standard.
    let mut si: STARTUPINFOW = unsafe { zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };

    // SAFETY: `wide_app` is NUL-terminated, `wide_cmd` is mutable NUL-terminated UTF-16.
    let ok = unsafe {
        CreateProcessW(
            wide_app.as_ptr(),
            wide_cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            DEBUG_ONLY_THIS_PROCESS,
            null(),
            null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "CreateProcessW(DEBUG_ONLY_THIS_PROCESS, '{}')",
            taskmgr_path.display()
        )));
    }

    // Wrap both kernel handles immediately so they cannot leak on any exit path.
    let _proc_handle = OwnedHandle::new(pi.hProcess);
    let _thread_handle = OwnedHandle::new(pi.hThread);
    let child_pid = pi.dwProcessId;

    // Ensure exiting our thread/process never terminates the newly launched Task Manager,
    // then immediately detach as debugger so Task Manager runs normally.
    // SAFETY: This thread is the active debugger of `child_pid`.
    unsafe {
        let _ = DebugSetProcessKillOnExit(0);
        let detached = DebugActiveProcessStop(child_pid);
        if detached == 0 {
            warn!(
                pid = child_pid,
                code = GetLastError(),
                "DebugActiveProcessStop failed after Tier 2 Taskmgr launch"
            );
        }
    }
    Ok(())
}

/// Executes the 3-tier Native Task Manager Escape Hatch so the user can ALWAYS launch
/// genuine Windows `Taskmgr.exe` even while IFEO replacement is active.
///
/// Serialized with a process-wide mutex to prevent concurrent unhook/restore races.
pub fn launch_native_taskmgr_escape_hatch() -> Result<()> {
    launch_native_taskmgr_escape_hatch_detailed().map(|_| ())
}

/// Executes the 3-tier Native Task Manager Escape Hatch and reports which tier succeeded.
pub fn launch_native_taskmgr_escape_hatch_detailed() -> Result<EscapeHatchTier> {
    let _guard = ESCAPE_HATCH_LOCK.lock();
    let taskmgr_path = native_taskmgr_path();

    // Fast path: if IFEO is demonstrably inactive, launch native Taskmgr directly.
    if matches!(read_ifeo_debugger(), Ok(None)) {
        shell_execute_taskmgr(&taskmgr_path, false)?;
        return Ok(EscapeHatchTier::DirectNoIfeo);
    }

    let elevated = is_elevated();

    // Tier 1A (Elevated direct RAII unhook): preserves full `autoElevate` + `uiAccess`.
    if elevated {
        match IfeoUnhookGuard::acquire() {
            Ok(mut unhook) => {
                let spawn_res = shell_execute_taskmgr(&taskmgr_path, unhook.was_hooked());
                if let Err(restore_err) = unhook.restore_now() {
                    warn!(error = %restore_err, "failed to restore IFEO immediately after Tier 1A launch");
                }
                match spawn_res {
                    Ok(()) => return Ok(EscapeHatchTier::Tier1ElevatedUnhook),
                    Err(err) => {
                        warn!(error = %err, "Tier 1A ShellExecuteExW(Taskmgr) failed; trying Tier 2");
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "Tier 1A IfeoUnhookGuard::acquire failed; trying Tier 2");
            }
        }
    } else {
        // Tier 1B (Non-elevated via optional Helper Service): service holds a bounded
        // server-side watchdog unhook while our interactive process spawns Taskmgr in
        // the user's desktop session.
        let client = ServiceClient::new();
        match client.begin_native_taskmgr_launch(DEFAULT_NATIVE_TASKMGR_WINDOW_MS) {
            Ok((token, _expires_ms)) => {
                let mut remote_guard = RemoteUnhookGuard {
                    client,
                    token,
                    released: false,
                };
                let spawn_res = shell_execute_taskmgr(&taskmgr_path, true);
                remote_guard.release_now();
                match spawn_res {
                    Ok(()) => return Ok(EscapeHatchTier::Tier1ServiceUnhook),
                    Err(err) => {
                        warn!(error = %err, "Tier 1B ShellExecuteExW(Taskmgr) failed; falling back to Tier 2");
                    }
                }
            }
            Err(err) => {
                debug!(error = %err, "Tier 1B helper service unavailable; falling back to Tier 2");
            }
        }
    }

    // Tier 2: `DEBUG_ONLY_THIS_PROCESS` bypasses IFEO inside `CreateProcessInternalW`.
    let tier2_err = match launch_taskmgr_debug_bypass(&taskmgr_path) {
        Ok(()) => return Ok(EscapeHatchTier::Tier2DebugBypass),
        Err(err) => {
            if matches!(err, SysError::Win32 { code, .. } if code == ERROR_ELEVATION_REQUIRED) {
                debug!(
                    "Tier 2 returned ERROR_ELEVATION_REQUIRED (expected from Medium-IL); falling through to Tier 3"
                );
            } else {
                warn!(error = %err, "Tier 2 DEBUG_ONLY_THIS_PROCESS launch failed; falling through to Tier 3");
            }
            err
        }
    };

    // Tier 3 (Non-elevated trampoline): spawn elevated `rustmgr.exe --native-taskmgr` via
    // `ShellExecuteExW("runas")` so the elevated child executes Tier 1A atomically and exits.
    if !elevated {
        let trampoline_args = vec![
            NATIVE_TASKMGR_FLAG.to_string(),
            "--no-shift-bypass".to_string(),
        ];
        match relaunch_current_exe_elevated(&trampoline_args)? {
            ElevationOutcome::Launched => return Ok(EscapeHatchTier::Tier3ElevatedTrampoline),
            ElevationOutcome::Cancelled => {
                return Err(SysError::from_win32(
                    ERROR_CANCELLED,
                    "native Task Manager elevation cancelled by user",
                ));
            }
            ElevationOutcome::AlreadyElevated => {}
        }
    }

    Err(tier2_err)
}

/// Best-effort emergency IFEO unhook invoked during fatal panics or GPU initialization failure.
///
/// Tries direct registry removal (`disable_ifeo(Some(&current_exe))`) first, then falls back
/// to the `rustmgr-svc` helper service (`DisableIfeo { force: false }`) with a short bounded
/// timeout, and appends the outcome to `%LOCALAPPDATA%\rustmgr\crash.log` whenever IFEO was
/// active. Guaranteed never to panic.
pub fn emergency_unhook_ifeo_on_failure() -> EmergencyUnhookOutcome {
    let outcome = emergency_unhook_ifeo_quiet();
    if !matches!(outcome, EmergencyUnhookOutcome::NotHooked) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = write_crash_log(
                &default_crash_log_dir(),
                "EMERGENCY_IFEO_UNHOOK",
                &format!("outcome: {outcome}"),
            );
        }));
    }
    outcome
}

/// Internal panic-proof unhook helper used by [`emergency_unhook_ifeo_on_failure`] and
/// `crate::failover` (which records the outcome inline inside its own crash log block).
pub(crate) fn emergency_unhook_ifeo_quiet() -> EmergencyUnhookOutcome {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let current_exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(err) => {
                return EmergencyUnhookOutcome::Failed(format!(
                    "failed to resolve current_exe: {err}"
                ));
            }
        };

        // Fast no-op when IFEO is not pointing at this executable.
        match query_ifeo_status(&current_exe) {
            IfeoStatus::Disabled | IfeoStatus::EnabledOther { .. } => {
                return EmergencyUnhookOutcome::NotHooked;
            }
            IfeoStatus::EnabledSelf { .. } | IfeoStatus::Error(_) => {}
        }

        match disable_ifeo(Some(&current_exe)) {
            Ok(true) => {
                info!("emergency IFEO unhook removed Debugger value directly");
                EmergencyUnhookOutcome::UnhookedDirectly
            }
            Ok(false) => EmergencyUnhookOutcome::NotHooked,
            Err(direct_err) => {
                let client = ServiceClient::with_timeout(EMERGENCY_SERVICE_TIMEOUT);
                match client.disable_ifeo(false) {
                    Ok(()) => {
                        info!("emergency IFEO unhook removed Debugger value via rustmgr-svc");
                        EmergencyUnhookOutcome::UnhookedViaService
                    }
                    Err(ipc_err) => {
                        warn!(
                            direct_error = %direct_err,
                            service_error = %ipc_err,
                            "emergency IFEO unhook failed both directly and via helper service"
                        );
                        EmergencyUnhookOutcome::Failed(format!(
                            "direct={direct_err}; service={ipc_err}"
                        ))
                    }
                }
            }
        }
    }));

    match result {
        Ok(outcome) => outcome,
        Err(_) => EmergencyUnhookOutcome::Failed("internal panic caught during unhook".to_string()),
    }
}
