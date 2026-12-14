use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedRegKey;
use crate::win32::privilege::normalize_shell_exe_path;
use crate::win32::strings::{from_wide_null, to_wide_null};

use super::*;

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

pub(super) fn read_debugger_from_open_key(key: &OwnedRegKey) -> Result<Option<String>> {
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
pub(super) fn delete_debugger_value_only() -> Result<bool> {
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
