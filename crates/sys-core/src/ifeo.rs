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

use std::fmt;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    GetLastError, S_FALSE, S_OK, WAIT_FAILED,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    DebugActiveProcessStop, DebugSetProcessKillOnExit,
};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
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
use crate::win32::handle::{OwnedHandle, OwnedRegKey};
use crate::win32::privilege::{
    ElevationOutcome, is_elevated, normalize_shell_exe_path, relaunch_current_exe_elevated,
};
use crate::win32::strings::{from_wide_null, to_wide_null};

/// Registry subkey under `HKEY_LOCAL_MACHINE` controlling IFEO interception of `taskmgr.exe`.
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
static ESCAPE_HATCH_LOCK: Mutex<()> = Mutex::new(());

/// Maximum wait time for `WaitForInputIdle` on a spawned `Taskmgr.exe` handle in Tier 1.
const TASKMGR_INPUT_IDLE_WAIT_MS: u32 = 1_200;
/// Short fallback delay when `ShellExecuteExW` does not yield a waitable `hProcess` or
/// `WaitForInputIdle` returns `WAIT_FAILED` (e.g. elevated broker handoff).
const TASKMGR_SPAWN_SETTLE_DELAY: Duration = Duration::from_millis(400);
/// Bounded helper-service IPC timeout used during crash/GPU-init emergency unhook.
const EMERGENCY_SERVICE_TIMEOUT: Duration = Duration::from_millis(400);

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
fn normalize_exe_key(path: &Path) -> String {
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
fn is_taskmgr_exe_arg(arg: &str) -> bool {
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
fn is_taskmgr_slash_switch(arg: &str) -> bool {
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

/// Reads the raw `Debugger` string value from [`IFEO_TASKMGR_SUBKEY`], returning `Ok(None)`
/// if the key or value does not exist.
pub fn read_ifeo_debugger() -> Result<Option<String>> {
    let wide_subkey = to_wide_null(IFEO_TASKMGR_SUBKEY);
    let mut raw_key = null_mut();
    // SAFETY: Standard read-only registry open targeting the native 64-bit HKLM hive.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide_subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut raw_key,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegOpenKeyExW(QUERY_VALUE)",
        ));
    }
    let key = OwnedRegKey::new(raw_key)
        .ok_or_else(|| SysError::from_registry(rc, IFEO_TASKMGR_SUBKEY, "RegOpenKeyExW null"))?;
    read_debugger_from_open_key(&key)
}

fn read_debugger_from_open_key(key: &OwnedRegKey) -> Result<Option<String>> {
    let wide_val = to_wide_null(IFEO_DEBUGGER_VALUE);
    let mut reg_type = 0u32;
    let mut byte_len = 0u32;

    // Sizing query first so arbitrarily long paths are never truncated.
    // SAFETY: Null data buffer queries required byte count for `Debugger`.
    let rc = unsafe {
        RegQueryValueExW(
            key.raw(),
            wide_val.as_ptr(),
            null(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegQueryValueExW(Debugger size)",
        ));
    }
    if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
        return Err(SysError::InvalidInput(format!(
            "unexpected IFEO Debugger registry value type {reg_type}"
        )));
    }
    if byte_len == 0 {
        return Ok(None);
    }
    // Cap at 64 KiB to guard against absurd/corrupt registry data.
    let clamped_bytes = (byte_len as usize).min(64 * 1024);
    let u16_len = clamped_bytes.div_ceil(2) + 1;
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (buf.len() * 2) as u32;

    // SAFETY: `buf` is valid writable UTF-16 storage of `actual_bytes` bytes.
    let rc = unsafe {
        RegQueryValueExW(
            key.raw(),
            wide_val.as_ptr(),
            null(),
            &mut reg_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual_bytes,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegQueryValueExW(Debugger)",
        ));
    }
    let count = ((actual_bytes as usize) / 2).min(buf.len());
    let decoded = from_wide_null(&buf[..count]).trim().to_string();
    if decoded.is_empty() {
        Ok(None)
    } else {
        Ok(Some(decoded))
    }
}

/// Queries the live IFEO `taskmgr.exe` replacement status relative to `current_exe`.
///
/// Works for non-elevated standard users (read-only HKLM access) and never panics.
#[must_use]
pub fn query_ifeo_status(current_exe: &Path) -> IfeoStatus {
    match read_ifeo_debugger() {
        Ok(debugger) => classify_ifeo_status(debugger.as_deref(), current_exe),
        Err(err) => IfeoStatus::Error(err.to_string()),
    }
}

/// Registers `exe_path` as the IFEO `Debugger` for `taskmgr.exe`.
///
/// Validates that `exe_path` exists on disk and has an `.exe` extension, canonicalizes it,
/// and writes `"<canonical_path>" --ifeo-launched` as `REG_SZ`.
///
/// Requires Administrator privileges (or `LocalSystem` via `rustmgr-svc`).
pub fn enable_ifeo(exe_path: &Path) -> Result<()> {
    if !exe_path.is_file() {
        return Err(SysError::NotFound {
            context: format!("IFEO target executable '{}'", exe_path.display()),
        });
    }
    let is_exe = exe_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(SysError::InvalidInput(format!(
            "IFEO target '{}' must be an .exe executable",
            exe_path.display()
        )));
    }

    let canonical = std::fs::canonicalize(exe_path)?;
    let normalized = normalize_shell_exe_path(&canonical);
    let lossy = normalized.to_string_lossy();
    if lossy.contains('"') || lossy.contains('\0') {
        return Err(SysError::InvalidInput(format!(
            "IFEO target path '{}' contains disallowed characters",
            normalized.display()
        )));
    }

    let debugger_value = format_debugger_value(&normalized);
    restore_ifeo_debugger(&debugger_value)
}

/// Writes an exact raw `Debugger` `REG_SZ` string to [`IFEO_TASKMGR_SUBKEY`].
///
/// Used internally by [`enable_ifeo`], [`IfeoUnhookGuard`], and the `rustmgr-svc` temporary
/// escape-hatch watchdog to restore a previously snapshotted `Debugger` value verbatim.
pub fn restore_ifeo_debugger(raw_debugger: &str) -> Result<()> {
    let trimmed = raw_debugger.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(SysError::InvalidInput(
            "IFEO Debugger value must be non-empty and contain no NUL bytes".to_string(),
        ));
    }

    let wide_subkey = to_wide_null(IFEO_TASKMGR_SUBKEY);
    let mut raw_key = null_mut();
    // SAFETY: Creates or opens the 64-bit HKLM IFEO key with write+query rights.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            wide_subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            null(),
            &mut raw_key,
            null_mut(),
        )
    };
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegCreateKeyExW(SET_VALUE|QUERY_VALUE)",
        ));
    }
    let key = OwnedRegKey::new(raw_key)
        .ok_or_else(|| SysError::from_registry(rc, IFEO_TASKMGR_SUBKEY, "RegCreateKeyExW null"))?;

    let wide_val_name = to_wide_null(IFEO_DEBUGGER_VALUE);
    let wide_data = to_wide_null(trimmed);
    let byte_len = (wide_data.len() * size_of::<u16>()) as u32;

    // SAFETY: `key` is owned and valid; `wide_data` is NUL-terminated UTF-16 matching `byte_len`.
    let rc = unsafe {
        RegSetValueExW(
            key.raw(),
            wide_val_name.as_ptr(),
            0,
            REG_SZ,
            wide_data.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegSetValueExW(Debugger)",
        ));
    }
    Ok(())
}

/// Removes the IFEO `Debugger` value for `taskmgr.exe`.
///
/// - When `only_if_matching` is `Some(expected_exe)`, removes `Debugger` ONLY if its parsed
///   executable path matches `expected_exe` (preventing accidental removal of another tool
///   such as Sysinternals Process Explorer).
/// - When `only_if_matching` is `None`, removes any existing `Debugger` value unconditionally.
/// - Cleans up the empty `taskmgr.exe` IFEO subkey best-effort if it has no remaining values
///   or subkeys.
///
/// Returns `Ok(true)` if a `Debugger` value was removed, or `Ok(false)` if IFEO was already
/// disabled or did not match `only_if_matching`.
pub fn disable_ifeo(only_if_matching: Option<&Path>) -> Result<bool> {
    let wide_subkey = to_wide_null(IFEO_TASKMGR_SUBKEY);
    let mut raw_key = null_mut();
    // SAFETY: Opens existing 64-bit HKLM IFEO key for query + value deletion.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide_subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut raw_key,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(false);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegOpenKeyExW(QUERY_VALUE|SET_VALUE)",
        ));
    }
    let key = OwnedRegKey::new(raw_key)
        .ok_or_else(|| SysError::from_registry(rc, IFEO_TASKMGR_SUBKEY, "RegOpenKeyExW null"))?;

    let existing = read_debugger_from_open_key(&key)?;
    let Some(raw_debugger) = existing else {
        return Ok(false);
    };

    if let Some(expected_exe) = only_if_matching {
        let matches_self = parse_debugger_exe(&raw_debugger)
            .is_some_and(|exe| paths_refer_to_same_exe(Path::new(&exe), expected_exe));
        if !matches_self {
            return Ok(false);
        }
    }

    let wide_val_name = to_wide_null(IFEO_DEBUGGER_VALUE);
    // SAFETY: `key` is a valid owned HKEY with `KEY_SET_VALUE`.
    let rc = unsafe { RegDeleteValueW(key.raw(), wide_val_name.as_ptr()) };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegDeleteValueW(Debugger)",
        ));
    }

    // Best-effort cleanup of the `taskmgr.exe` IFEO subkey if completely empty.
    let mut subkeys = 0u32;
    let mut values = 0u32;
    // SAFETY: Queries remaining subkey/value counts on open handle.
    let info_rc = unsafe {
        RegQueryInfoKeyW(
            key.raw(),
            null_mut(),
            null_mut(),
            null(),
            &mut subkeys,
            null_mut(),
            null_mut(),
            &mut values,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    // Close our handle before attempting subkey deletion.
    drop(key);

    if info_rc == 0 && subkeys == 0 && values == 0 {
        // SAFETY: Deletes the now-empty `taskmgr.exe` IFEO subkey; failure is harmless.
        let _ = unsafe {
            RegDeleteKeyExW(HKEY_LOCAL_MACHINE, wide_subkey.as_ptr(), KEY_WOW64_64KEY, 0)
        };
    }

    Ok(true)
}

/// Deletes only the `Debugger` value while keeping the `taskmgr.exe` IFEO subkey intact
/// (used by [`IfeoUnhookGuard`] when restoring immediately afterwards).
fn delete_debugger_value_only() -> Result<bool> {
    let wide_subkey = to_wide_null(IFEO_TASKMGR_SUBKEY);
    let mut raw_key = null_mut();
    // SAFETY: Opens existing 64-bit HKLM IFEO key with `KEY_SET_VALUE`.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide_subkey.as_ptr(),
            0,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut raw_key,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(false);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegOpenKeyExW(SET_VALUE)",
        ));
    }
    let key = OwnedRegKey::new(raw_key)
        .ok_or_else(|| SysError::from_registry(rc, IFEO_TASKMGR_SUBKEY, "RegOpenKeyExW null"))?;

    let wide_val_name = to_wide_null(IFEO_DEBUGGER_VALUE);
    // SAFETY: `key` is owned and valid.
    let rc = unsafe { RegDeleteValueW(key.raw(), wide_val_name.as_ptr()) };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            IFEO_TASKMGR_SUBKEY,
            "RegDeleteValueW(Debugger)",
        ));
    }
    Ok(true)
}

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
struct RemoteUnhookGuard {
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
struct ComInitGuard {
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
fn shell_execute_taskmgr(taskmgr_path: &Path, wait_for_spawn: bool) -> Result<()> {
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
fn launch_taskmgr_debug_bypass(taskmgr_path: &Path) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|&x| x.to_string()).collect()
    }

    #[test]
    fn parses_quoted_unquoted_and_spaced_debugger_exe_paths() {
        assert_eq!(
            parse_debugger_exe(r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#),
            Some(r"C:\Program Files\rustmgr\rustmgr.exe".to_string())
        );
        assert_eq!(
            parse_debugger_exe(r#""C:\Users\тест\AppData\Local\rustmgr.exe""#),
            Some(r"C:\Users\тест\AppData\Local\rustmgr.exe".to_string())
        );
        assert_eq!(
            parse_debugger_exe(r"C:\Tools\procexp64.exe /t"),
            Some(r"C:\Tools\procexp64.exe".to_string())
        );
        assert_eq!(
            parse_debugger_exe(r"C:\Program Files\Sysinternals\procexp64.exe /e"),
            Some(r"C:\Program Files\Sysinternals\procexp64.exe".to_string())
        );
        assert_eq!(
            parse_debugger_exe(r"C:\Tools\custom_debugger --flag"),
            Some(r"C:\Tools\custom_debugger".to_string())
        );
        assert_eq!(parse_debugger_exe("   "), None);
        assert_eq!(parse_debugger_exe(r#""""#), None);
        assert_eq!(parse_debugger_exe(r#""C:\unclosed\rustmgr.exe"#), None);
    }

    #[test]
    fn formats_debugger_value_with_quotes_and_flag() {
        let formatted =
            format_debugger_value(Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe"));
        assert_eq!(
            formatted,
            r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#
        );
    }

    #[test]
    fn detects_and_strips_ifeo_arguments_cleanly() {
        // Non-IFEO invocations are untouched.
        let normal = s(&["--tab=performance", "--allow-multiple"]);
        assert!(!is_ifeo_invocation(&normal));
        assert_eq!(strip_ifeo_args(&normal), normal);

        // Standard Windows 10/11 Ctrl+Shift+Esc IFEO launch (`taskmgr.exe /7`).
        let ctrl_shift_esc = s(&["--ifeo-launched", r"C:\Windows\System32\Taskmgr.exe", "/7"]);
        assert!(is_ifeo_invocation(&ctrl_shift_esc));
        assert_eq!(strip_ifeo_args(&ctrl_shift_esc), Vec::<String>::new());

        // Ctrl+Alt+Del -> Task Manager (`/4`) plus explicit rustmgr tab flag.
        let with_tab = s(&[
            "--ifeo-launched",
            r"C:\Windows\System32\taskmgr.exe",
            "/4",
            "--tab=services",
        ]);
        assert_eq!(strip_ifeo_args(&with_tab), s(&["--tab=services"]));

        // Bare `taskmgr.exe` or SysWOW64 variant with `--native-taskmgr`.
        let bare = s(&["--ifeo-launched", "taskmgr.exe", "--native-taskmgr"]);
        assert_eq!(strip_ifeo_args(&bare), s(&["--native-taskmgr"]));

        let wow64 = s(&[
            "--tab=startup",
            "--ifeo-launched",
            r"C:\Windows\SysWOW64\Taskmgr.exe",
            "/d",
        ]);
        assert_eq!(strip_ifeo_args(&wow64), s(&["--tab=startup"]));

        // Quoted taskmgr path with trailing whitespace / mixed case flag.
        let quoted = s(&[
            "--IFEO-LAUNCHED",
            r#""C:\Windows\System32\Taskmgr.exe""#,
            "/2",
        ]);
        assert!(is_ifeo_invocation(&quoted));
        assert_eq!(strip_ifeo_args(&quoted), Vec::<String>::new());
    }

    #[test]
    fn classifies_ifeo_status_accurately_across_case_and_verbatim_prefixes() {
        let self_exe = Path::new(r"C:\Program Files\rustmgr\rustmgr.exe");

        assert_eq!(classify_ifeo_status(None, self_exe), IfeoStatus::Disabled);
        assert_eq!(
            classify_ifeo_status(Some("   "), self_exe),
            IfeoStatus::Disabled
        );

        let self_dbg = r#""c:\program files\rustmgr\RUSTMGR.EXE" --ifeo-launched"#;
        let status = classify_ifeo_status(Some(self_dbg), self_exe);
        assert_eq!(
            status,
            IfeoStatus::EnabledSelf {
                debugger: self_dbg.to_string()
            }
        );
        assert!(status.is_enabled_self());
        assert!(status.is_active());
        assert_eq!(status.debugger(), Some(self_dbg));

        // Verbatim `\\?\` prefix on current_exe still matches self.
        let verbatim_self = Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe");
        assert!(classify_ifeo_status(Some(self_dbg), verbatim_self).is_enabled_self());

        // Different tool (Process Explorer) classifies as EnabledOther.
        let other_dbg = r#""C:\Tools\Sysinternals\procexp64.exe" /e"#;
        let other_status = classify_ifeo_status(Some(other_dbg), self_exe);
        assert_eq!(
            other_status,
            IfeoStatus::EnabledOther {
                debugger: other_dbg.to_string()
            }
        );
        assert!(!other_status.is_enabled_self());
        assert!(other_status.is_active());
        assert_eq!(other_status.debugger(), Some(other_dbg));
    }

    #[test]
    fn enable_ifeo_validates_target_before_touching_registry() {
        let missing = Path::new(r"C:\nonexistent_rustmgr_dir_12345\rustmgr.exe");
        assert!(enable_ifeo(missing).unwrap_err().is_not_found());

        // Non-.exe existing file must be rejected as InvalidInput.
        let tmp_txt =
            std::env::temp_dir().join(format!("rustmgr_ifeo_invalid_{}.txt", std::process::id()));
        std::fs::write(&tmp_txt, b"not an exe").expect("write temp file");
        let err = enable_ifeo(&tmp_txt).expect_err("non-.exe must be rejected");
        let _ = std::fs::remove_file(&tmp_txt);
        assert!(matches!(err, SysError::InvalidInput(_)));
    }

    #[test]
    fn live_readonly_query_ifeo_status_succeeds_without_mutation() {
        let current_exe = std::env::current_exe().expect("current_exe");
        let status = query_ifeo_status(&current_exe);
        assert!(
            !matches!(status, IfeoStatus::Error(_)),
            "read-only IFEO query should not error: {status:?}"
        );
        assert!(
            native_taskmgr_path()
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("taskmgr.exe")
        );
    }
}
