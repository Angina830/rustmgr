//! Reversible Image File Execution Options (IFEO) `taskmgr.exe` replacement,
//! command-line normalization, 3-tier Native Task Manager Escape Hatch, and
//! crash/GPU-init emergency auto-unhook.
//!
//! # Safety Invariants
//! - Every Win32 `HKEY` and `HANDLE` is wrapped in RAII types (`OwnedRegKey`, `OwnedHandle`)
//!   ensuring zero handle leaks.
//! - Temporary IFEO unhooks are wrapped in [`IfeoUnhookGuard`] (local elevated Tier 1) or
//!   a bounded server-side watchdog lease (`rustmgr-svc` Tier 1B), guaranteeing restoration
//!   even on errors or panics.
//! - [`emergency_unhook_ifeo_on_failure`] is panic-proof (`catch_unwind`) and never strands
//!   the user without Task Manager if `rustmgr` crashes or fails GPU initialization.

mod escape_hatch;
mod registry;
#[cfg(test)]
mod tests;

pub(crate) use escape_hatch::emergency_unhook_ifeo_quiet;
pub use escape_hatch::{
    IfeoUnhookGuard, emergency_unhook_ifeo_on_failure, launch_native_taskmgr_escape_hatch,
    launch_native_taskmgr_escape_hatch_detailed,
};
pub use registry::{
    disable_ifeo, enable_ifeo, query_ifeo_status, read_ifeo_debugger, restore_ifeo_debugger,
};

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::win32::privilege::normalize_shell_exe_path;

pub const IFEO_TASKMGR_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";
/// Registry value name within [`IFEO_TASKMGR_SUBKEY`] specifying the replacement debugger command.
pub const IFEO_DEBUGGER_VALUE: &str = "Debugger";
/// Sentinel flag written into the IFEO `Debugger` value so `rustmgr` detects IFEO launches
/// and strips the Windows-appended `taskmgr.exe` arguments cleanly.
pub const IFEO_LAUNCHED_FLAG: &str = "--ifeo-launched";
/// CLI flag invoking the native Task Manager escape hatch directly (also used for Tier 3
/// elevated trampoline relaunch).
pub const NATIVE_TASKMGR_FLAG: &str = "--native-taskmgr";

/// Process-wide lock serializing concurrent escape-hatch launches so overlapping calls never
/// race while temporarily unhooking and restoring the IFEO `Debugger` value.
pub(super) static ESCAPE_HATCH_LOCK: Mutex<()> = Mutex::new(());

/// Maximum wait time for `WaitForInputIdle` on a spawned `Taskmgr.exe` handle in Tier 1.
pub(super) const TASKMGR_INPUT_IDLE_WAIT_MS: u32 = 1_200;
/// Short fallback delay when `ShellExecuteExW` does not yield a waitable `hProcess` or
/// `WaitForInputIdle` returns `WAIT_FAILED` (e.g. elevated broker handoff).
pub(super) const TASKMGR_SPAWN_SETTLE_DELAY: Duration = Duration::from_millis(400);
/// Bounded helper-service IPC timeout used during crash/GPU-init emergency unhook.
pub(super) const EMERGENCY_SERVICE_TIMEOUT: Duration = Duration::from_millis(400);

/// Current Image File Execution Options (`taskmgr.exe`) replacement state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IfeoStatus {
    /// No `Debugger` value is configured for `taskmgr.exe`.
    Disabled,
    /// `taskmgr.exe` is redirected to this `rustmgr` executable.
    EnabledSelf { debugger: String },
    /// `taskmgr.exe` is redirected to a different executable (for example Process Explorer).
    EnabledOther { debugger: String },
    /// Querying the registry returned an unexpected error.
    Error(String),
}

impl IfeoStatus {
    /// Returns `true` if `taskmgr.exe` is currently replaced by this `rustmgr` executable.
    #[must_use]
    pub const fn is_enabled_self(&self) -> bool {
        matches!(self, Self::EnabledSelf { .. })
    }

    /// Returns `true` if any IFEO debugger (`rustmgr` or another tool) is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::EnabledSelf { .. } | Self::EnabledOther { .. })
    }

    /// Returns the raw `Debugger` registry value if IFEO is enabled.
    #[must_use]
    pub fn debugger(&self) -> Option<&str> {
        match self {
            Self::EnabledSelf { debugger } | Self::EnabledOther { debugger } => {
                Some(debugger.as_str())
            }
            Self::Disabled | Self::Error(_) => None,
        }
    }
}

/// Which tier of the 3-tier Native Task Manager Escape Hatch satisfied a launch request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeHatchTier {
    /// IFEO was inactive; launched `Taskmgr.exe` directly via `ShellExecuteExW`.
    DirectNoIfeo,
    /// Tier 1 (Elevated): atomically unhooked via [`IfeoUnhookGuard`], spawned `Taskmgr.exe`
    /// with full `autoElevate` + `uiAccess`, and restored `Debugger` on drop.
    Tier1ElevatedUnhook,
    /// Tier 1 (Helper Service): acquired a bounded temporary unhook lease from `rustmgr-svc`,
    /// spawned `Taskmgr.exe` in the interactive user session, and ended the lease immediately.
    Tier1ServiceUnhook,
    /// Tier 2: bypassed IFEO via `CreateProcessW(..., DEBUG_ONLY_THIS_PROCESS)` followed by
    /// `DebugSetProcessKillOnExit(0)` + `DebugActiveProcessStop(pid)`.
    Tier2DebugBypass,
    /// Tier 3: launched elevated `rustmgr.exe --native-taskmgr` trampoline via `ShellExecuteExW("runas")`
    /// so the elevated child executes Tier 1 atomically and exits.
    Tier3ElevatedTrampoline,
}

/// Outcome of [`emergency_unhook_ifeo_on_failure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmergencyUnhookOutcome {
    /// IFEO was not pointing at this executable; no registry modification was needed.
    NotHooked,
    /// Successfully removed the IFEO `Debugger` value directly via Win32 Registry APIs.
    UnhookedDirectly,
    /// Successfully removed the IFEO `Debugger` value via `rustmgr-svc` helper IPC.
    UnhookedViaService,
    /// IFEO appeared to target this executable, but automatic unhook failed.
    Failed(String),
}

impl fmt::Display for EmergencyUnhookOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHooked => write!(f, "not_hooked"),
            Self::UnhookedDirectly => write!(f, "unhooked_directly"),
            Self::UnhookedViaService => write!(f, "unhooked_via_service"),
            Self::Failed(reason) => write!(f, "failed ({reason})"),
        }
    }
}

/// Returns the canonical path to native Windows Task Manager (`%SystemRoot%\System32\Taskmgr.exe`).
#[must_use]
pub fn native_taskmgr_path() -> PathBuf {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let candidate = PathBuf::from(sys_root).join("System32").join("Taskmgr.exe");
    if candidate.exists() {
        candidate
    } else {
        PathBuf::from("Taskmgr.exe")
    }
}

/// Formats the IFEO `Debugger` registry value cleanly as `"<exe_path>" --ifeo-launched`.
#[must_use]
pub fn format_debugger_value(exe_path: &Path) -> String {
    let normalized = normalize_shell_exe_path(exe_path);
    format!("\"{}\" {IFEO_LAUNCHED_FLAG}", normalized.display())
}

/// Extracts the executable path from a raw Windows IFEO `Debugger` command string.
///
/// Handles quoted paths with spaces, unquoted paths with arguments, and legacy unquoted
/// paths containing spaces up to the `.exe` boundary.
#[must_use]
pub fn parse_debugger_exe(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(after_open_quote) = trimmed.strip_prefix('"') {
        let close_idx = after_open_quote.find('"')?;
        let exe = after_open_quote[..close_idx].trim();
        return (!exe.is_empty()).then(|| exe.to_string());
    }

    // Legacy unquoted path containing spaces (e.g. `C:\Program Files\App\tool.exe --flag`):
    // look for `.exe` followed by end-of-string or whitespace.
    let lower = trimmed.to_ascii_lowercase();
    let mut search_start = 0usize;
    while let Some(rel) = lower[search_start..].find(".exe") {
        let end = search_start + rel + 4;
        let boundary_ok = trimmed[end..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace);
        if boundary_ok {
            let exe = trimmed[..end].trim();
            if !exe.is_empty() {
                return Some(exe.to_string());
            }
        }
        search_start = end;
    }

    let first = trimmed.split_whitespace().next()?.trim();
    (!first.is_empty()).then(|| first.to_string())
}

/// Normalizes an executable path for case-insensitive, prefix-agnostic comparison.
pub(super) fn normalize_exe_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = normalize_shell_exe_path(&resolved);
    cleaned
        .to_string_lossy()
        .trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_lowercase()
}

/// Returns `true` if `a` and `b` resolve to the same executable path (handling `\\?\`
/// verbatim prefixes, slashes, case differences, and symlinks/8.3 short paths when present).
#[must_use]
pub fn paths_refer_to_same_exe(a: &Path, b: &Path) -> bool {
    let ka = normalize_exe_key(a);
    let kb = normalize_exe_key(b);
    !ka.is_empty() && ka == kb
}

/// Pure helper classifying a raw IFEO `Debugger` value against `current_exe`.
#[must_use]
pub fn classify_ifeo_status(debugger: Option<&str>, current_exe: &Path) -> IfeoStatus {
    let Some(raw) = debugger.map(str::trim).filter(|s| !s.is_empty()) else {
        return IfeoStatus::Disabled;
    };
    if let Some(exe) = parse_debugger_exe(raw)
        && paths_refer_to_same_exe(Path::new(&exe), current_exe)
    {
        return IfeoStatus::EnabledSelf {
            debugger: raw.to_string(),
        };
    }
    IfeoStatus::EnabledOther {
        debugger: raw.to_string(),
    }
}

/// Returns `true` if `args` indicates `rustmgr` was launched by Windows via IFEO interception.
#[must_use]
pub fn is_ifeo_invocation(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg.eq_ignore_ascii_case(IFEO_LAUNCHED_FLAG))
}

/// Returns `true` if `arg` represents the Windows-injected `taskmgr.exe` executable path.
pub(super) fn is_taskmgr_exe_arg(arg: &str) -> bool {
    let trimmed = arg.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }
    let normalized = trimmed.replace('/', "\\");
    let file_name = normalized
        .rsplit('\\')
        .next()
        .unwrap_or(normalized.as_str());
    file_name.eq_ignore_ascii_case("taskmgr.exe") || file_name.eq_ignore_ascii_case("taskmgr")
}

/// Returns `true` if `arg` is a native Windows `taskmgr.exe` slash switch (e.g. `/4`, `/7`, `/d`)
/// injected alongside `taskmgr.exe` during IFEO launch (such as `Ctrl+Shift+Esc` -> `/7`).
pub(super) fn is_taskmgr_slash_switch(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty() && rest.len() <= 4 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Strips Windows IFEO interception tokens (`--ifeo-launched`, the Windows-appended
/// `C:\Windows\System32\Taskmgr.exe` / `taskmgr.exe` path, and trailing native Taskmgr
/// slash switches like `/4` or `/7`) while preserving all `rustmgr` CLI flags such as
/// `--tab=performance` or `--native-taskmgr`.
///
/// Non-IFEO argument lists (without `--ifeo-launched`) are returned unchanged.
#[must_use]
pub fn strip_ifeo_args(args: &[String]) -> Vec<String> {
    if !is_ifeo_invocation(args) {
        return args.to_vec();
    }

    let mut out = Vec::with_capacity(args.len());
    let mut seen_ifeo_flag = false;
    let mut stripped_taskmgr_path = false;
    let mut stripping_taskmgr_switches = false;

    for arg in args {
        if arg.eq_ignore_ascii_case(IFEO_LAUNCHED_FLAG) {
            seen_ifeo_flag = true;
            continue;
        }
        if seen_ifeo_flag && !stripped_taskmgr_path && is_taskmgr_exe_arg(arg) {
            stripped_taskmgr_path = true;
            stripping_taskmgr_switches = true;
            continue;
        }
        if stripping_taskmgr_switches {
            if is_taskmgr_slash_switch(arg) {
                continue;
            }
            stripping_taskmgr_switches = false;
        }
        out.push(arg.clone());
    }
    out
}

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::error::{Result, SysError};
    pub use crate::failover::{default_crash_log_dir, write_crash_log};
    pub use crate::service_ipc::{DEFAULT_NATIVE_TASKMGR_WINDOW_MS, ServiceClient};
    pub use crate::win32::handle::{OwnedHandle, OwnedRegKey};
    pub use crate::win32::privilege::{
        ElevationOutcome, is_elevated, normalize_shell_exe_path, relaunch_current_exe_elevated,
    };
    pub use crate::win32::strings::{from_wide_null, to_wide_null};
    pub use parking_lot::Mutex;
    pub use serde::{Deserialize, Serialize};
    pub use std::fmt;
    pub use std::mem::{size_of, zeroed};
    pub use std::path::{Path, PathBuf};
    pub use std::ptr::{null, null_mut};
    pub use std::time::Duration;
    pub use tracing::{debug, info, warn};
    pub use windows_sys::Win32::Foundation::{
        ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
        GetLastError, S_FALSE, S_OK, WAIT_FAILED,
    };
    pub use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    pub use windows_sys::Win32::System::Diagnostics::Debug::{
        DebugActiveProcessStop, DebugSetProcessKillOnExit,
    };
    pub use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW,
        RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
    };
    pub use windows_sys::Win32::System::Threading::{
        CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
        WaitForInputIdle,
    };
    pub use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };
    pub use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
}
