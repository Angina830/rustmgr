//! Process privilege & elevation utilities (`SeDebugPrivilege`, `is_elevated`).

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, GetLastError, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenElevation,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::to_wide_null;

/// Returns `true` if the current process is running with elevated (Administrator) privileges.
#[must_use]
pub fn is_elevated() -> bool {
    let mut raw_token = null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `raw_token` is valid output memory.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
    if ok == 0 {
        return false;
    }
    let Some(token) = OwnedHandle::new(raw_token) else {
        return false;
    };

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut ret_len = 0u32;
    // SAFETY: `elevation` matches `TokenElevation` layout and size.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Attempts to enable `SeDebugPrivilege` on the current process token.
///
/// Succeeds if the current token holds the privilege (typically when elevated).
/// Returns [`SysError::AccessDenied`] when running as a standard non-elevated user.
pub fn enable_debug_privilege() -> Result<()> {
    enable_privilege("SeDebugPrivilege")
}

/// Attempts to enable an arbitrary named Windows privilege on the current process token.
pub fn enable_privilege(privilege_name: &str) -> Result<()> {
    let mut raw_token = null_mut();
    // SAFETY: `GetCurrentProcess` pseudo-handle is always valid.
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw_token,
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32("OpenProcessToken"));
    }
    let token = OwnedHandle::new(raw_token)
        .ok_or_else(|| SysError::last_win32("OpenProcessToken returned null handle"))?;

    let wide_name = to_wide_null(privilege_name);
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: `wide_name` is NUL-terminated; `luid` is valid output storage.
    let ok = unsafe { LookupPrivilegeValueW(std::ptr::null(), wide_name.as_ptr(), &mut luid) };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "LookupPrivilegeValueW({privilege_name})"
        )));
    }

    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: `tp` is properly initialized for `PrivilegeCount = 1`.
    let ok = unsafe {
        AdjustTokenPrivileges(
            token.raw(),
            0,
            &tp,
            size_of::<TOKEN_PRIVILEGES>() as u32,
            null_mut(),
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "AdjustTokenPrivileges({privilege_name})"
        )));
    }
    // `AdjustTokenPrivileges` returns non-zero even if `ERROR_NOT_ALL_ASSIGNED` occurred!
    // SAFETY: Thread-local Win32 error state.
    let err = unsafe { GetLastError() };
    if err == ERROR_NOT_ALL_ASSIGNED {
        return Err(SysError::AccessDenied {
            context: format!("privilege '{privilege_name}' not held by current token"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_elevated_does_not_panic() {
        let _elevated = is_elevated();
    }

    #[test]
    fn enable_debug_privilege_returns_ok_or_access_denied() {
        match enable_debug_privilege() {
            Ok(()) => {}
            Err(e) => assert!(
                e.is_access_denied(),
                "unexpected error enabling SeDebugPrivilege: {e:?}"
            ),
        }
    }
}
