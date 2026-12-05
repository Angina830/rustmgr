//! Process security token inspection: owner account & SID, Integrity Level,
//! UAC elevation status/type, AppContainer status, and token privileges.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LUID_AND_ATTRIBUTES,
    LookupAccountSidW, LookupPrivilegeNameW, PSID, SE_PRIVILEGE_ENABLED,
    SE_PRIVILEGE_ENABLED_BY_DEFAULT, SE_PRIVILEGE_REMOVED, SID_NAME_USE,
    TOKEN_APPCONTAINER_INFORMATION, TOKEN_ELEVATION, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenAppContainerSid,
    TokenElevation, TokenElevationType, TokenElevationTypeDefault, TokenElevationTypeFull,
    TokenElevationTypeLimited, TokenIntegrityLevel, TokenIsAppContainer, TokenPrivileges,
    TokenSessionId, TokenUser,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::error::{Result, SysError};
use crate::win32::handle::{OwnedHandle, OwnedLocalAlloc};
use crate::win32::strings::{from_wide_null, from_wide_ptr};

/// Mandatory Integrity Control level of a Windows process token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum IntegrityLevel {
    Untrusted,
    Low,
    Medium,
    MediumPlus,
    High,
    System,
    ProtectedProcess,
    #[default]
    Unknown,
}

impl IntegrityLevel {
    /// Maps a Windows Mandatory Label RID (`SECURITY_MANDATORY_*_RID`) to an [`IntegrityLevel`].
    #[must_use]
    pub const fn from_rid(rid: u32) -> Self {
        match rid {
            0x0000..=0x0FFF => Self::Untrusted,
            0x1000..=0x1FFF => Self::Low,
            0x2000..=0x20FF => Self::Medium,
            0x2100..=0x2FFF => Self::MediumPlus,
            0x3000..=0x3FFF => Self::High,
            0x4000..=0x4FFF => Self::System,
            0x5000.. => Self::ProtectedProcess,
        }
    }
}

/// UAC token elevation classification (`TOKEN_ELEVATION_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ElevationType {
    /// Standard token without split UAC (e.g. non-admin user or UAC disabled).
    Default,
    /// Elevated administrator token (`TokenElevationTypeFull`).
    Full,
    /// Filtered standard token of an administrator account (`TokenElevationTypeLimited`).
    Limited,
    #[default]
    Unknown,
}

impl ElevationType {
    #[must_use]
    const fn from_raw(raw: i32) -> Self {
        if raw == TokenElevationTypeDefault {
            Self::Default
        } else if raw == TokenElevationTypeFull {
            Self::Full
        } else if raw == TokenElevationTypeLimited {
            Self::Limited
        } else {
            Self::Unknown
        }
    }
}

/// Single privilege entry held by a process token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenPrivilege {
    /// Symbolic Windows privilege name (e.g. `SeDebugPrivilege`, `SeShutdownPrivilege`).
    pub name: String,
    /// Currently enabled (`SE_PRIVILEGE_ENABLED`).
    pub enabled: bool,
    /// Enabled by default (`SE_PRIVILEGE_ENABLED_BY_DEFAULT`).
    pub enabled_by_default: bool,
    /// Explicitly removed from the token (`SE_PRIVILEGE_REMOVED`).
    pub removed: bool,
}

/// Security token details for a running Windows process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenInfo {
    /// Resolved owner account (`DOMAIN\User` or `User`).
    pub user_name: Option<String>,
    /// Owner SID string (`S-1-5-21-...`).
    pub user_sid: Option<String>,
    /// Mandatory Integrity Level classification.
    pub integrity_level: IntegrityLevel,
    /// Raw integrity RID value when available (e.g. `0x2000` for Medium).
    pub integrity_rid: Option<u32>,
    /// Whether the token is running with elevated privileges (`TOKEN_ELEVATION`).
    pub is_elevated: bool,
    /// Split-token UAC elevation type.
    pub elevation_type: ElevationType,
    /// Whether the process runs inside a Windows AppContainer sandbox.
    pub is_app_container: bool,
    /// AppContainer package SID when `is_app_container == true`.
    pub app_container_sid: Option<String>,
    /// Terminal Services session ID associated with the token.
    pub session_id: Option<u32>,
    /// Privileges held by the token (sorted: enabled first, then alphabetical).
    pub privileges: Vec<TokenPrivilege>,
}

/// Inspects the primary security token of `pid`.
///
/// Uses `PROCESS_QUERY_LIMITED_INFORMATION` + `TOKEN_QUERY`, which works on standard user
/// processes and many elevated/system processes without requiring `SeDebugPrivilege`.
pub fn inspect_token(pid: u32) -> Result<TokenInfo> {
    if pid == 0 {
        return Err(SysError::AccessDenied {
            context: "System Idle Process (PID 0) has no inspectable security token".to_string(),
        });
    }

    // SAFETY: Limited read-only process handle.
    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let proc_handle = OwnedHandle::new(raw_proc)
        .ok_or_else(|| SysError::last_win32(format!("OpenProcess(QUERY_LIMITED, pid={pid})")))?;

    let mut raw_token = null_mut();
    // SAFETY: Valid process handle; `raw_token` is valid output storage.
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return Err(SysError::last_win32(format!(
            "OpenProcessToken(TOKEN_QUERY, pid={pid})"
        )));
    }
    let token = OwnedHandle::new(raw_token).ok_or_else(|| {
        SysError::last_win32(format!("OpenProcessToken returned null (pid={pid})"))
    })?;

    let (user_name, user_sid) = query_token_user(&token);
    let (integrity_level, integrity_rid) = query_token_integrity(&token);
    let is_elevated = query_token_fixed::<TOKEN_ELEVATION>(&token, TokenElevation)
        .is_some_and(|e| e.TokenIsElevated != 0);
    let elevation_type = query_token_fixed::<i32>(&token, TokenElevationType)
        .map(ElevationType::from_raw)
        .unwrap_or(ElevationType::Unknown);
    let is_app_container =
        query_token_fixed::<u32>(&token, TokenIsAppContainer).is_some_and(|v| v != 0);
    let app_container_sid = if is_app_container {
        query_token_app_container_sid(&token)
    } else {
        None
    };
    let session_id = query_token_fixed::<u32>(&token, TokenSessionId);
    let privileges = query_token_privileges(&token);

    Ok(TokenInfo {
        user_name,
        user_sid,
        integrity_level,
        integrity_rid,
        is_elevated,
        elevation_type,
        is_app_container,
        app_container_sid,
        session_id,
        privileges,
    })
}

fn query_token_fixed<T: Copy + Default>(
    token: &OwnedHandle,
    class: TOKEN_INFORMATION_CLASS,
) -> Option<T> {
    let mut val = T::default();
    let mut ret_len = 0u32;
    // SAFETY: `val` has exact size `size_of::<T>()` matching the requested fixed-size info class.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            class,
            (&mut val as *mut T).cast::<c_void>(),
            size_of::<T>() as u32,
            &mut ret_len,
        )
    };
    if ok != 0 { Some(val) } else { None }
}

fn query_token_var(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u8>> {
    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size.
    unsafe {
        GetTokenInformation(token.raw(), class, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 256 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` has exact byte capacity `needed`.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            class,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    buf.truncate((needed as usize).min(buf.len()));
    Some(buf)
}

fn sid_to_string(sid: PSID) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut raw_ptr = null_mut();
    // SAFETY: `sid` is a valid Windows SID; `ConvertSidToStringSidW` allocates via `LocalAlloc`.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut raw_ptr) };
    if ok == 0 || raw_ptr.is_null() {
        return None;
    }
    let _guard = OwnedLocalAlloc::new(raw_ptr.cast::<c_void>())?;
    // SAFETY: `raw_ptr` is a NUL-terminated UTF-16 string owned until `_guard` drops.
    let s = unsafe { from_wide_ptr(raw_ptr) };
    if s.is_empty() { None } else { Some(s) }
}

fn lookup_sid_account(sid: PSID) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut name_buf = [0u16; 256];
    let mut name_len = name_buf.len() as u32;
    let mut domain_buf = [0u16; 256];
    let mut domain_len = domain_buf.len() as u32;
    let mut sid_use: SID_NAME_USE = 0;
    // SAFETY: `sid` is valid; buffers have exact element lengths `name_len` and `domain_len`.
    let ok = unsafe {
        LookupAccountSidW(
            null(),
            sid,
            name_buf.as_mut_ptr(),
            &mut name_len,
            domain_buf.as_mut_ptr(),
            &mut domain_len,
            &mut sid_use,
        )
    };
    if ok == 0 || name_len == 0 {
        return None;
    }
    let account = from_wide_null(&name_buf[..(name_len as usize).min(name_buf.len())]);
    let domain = from_wide_null(&domain_buf[..(domain_len as usize).min(domain_buf.len())]);
    if account.is_empty() {
        None
    } else if domain.is_empty() {
        Some(account)
    } else {
        Some(format!("{domain}\\{account}"))
    }
}

fn query_token_user(token: &OwnedHandle) -> (Option<String>, Option<String>) {
    let Some(buf) = query_token_var(token, TokenUser) else {
        return (None, None);
    };
    if buf.len() < size_of::<TOKEN_USER>() {
        return (None, None);
    }
    // SAFETY: `buf` begins with a kernel-populated `TOKEN_USER`.
    let tu = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_USER>()) };
    let sid = tu.User.Sid;
    (lookup_sid_account(sid), sid_to_string(sid))
}

fn query_token_integrity(token: &OwnedHandle) -> (IntegrityLevel, Option<u32>) {
    let Some(buf) = query_token_var(token, TokenIntegrityLevel) else {
        return (IntegrityLevel::Unknown, None);
    };
    if buf.len() < size_of::<TOKEN_MANDATORY_LABEL>() {
        return (IntegrityLevel::Unknown, None);
    }
    // SAFETY: `buf` begins with a kernel-populated `TOKEN_MANDATORY_LABEL`.
    let label = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    let sid = label.Label.Sid;
    if sid.is_null() {
        return (IntegrityLevel::Unknown, None);
    }
    // SAFETY: `sid` points into `buf` and is a valid Windows SID.
    let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
    if count_ptr.is_null() {
        return (IntegrityLevel::Unknown, None);
    }
    // SAFETY: `count_ptr` is non-null and points to the SID sub-authority count byte.
    let count = unsafe { *count_ptr };
    if count == 0 {
        return (IntegrityLevel::Unknown, None);
    }
    // SAFETY: `count - 1` is a valid sub-authority index for `sid`.
    let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return (IntegrityLevel::Unknown, None);
    }
    // SAFETY: `rid_ptr` is non-null and points to the final RID `u32`.
    let rid = unsafe { *rid_ptr };
    (IntegrityLevel::from_rid(rid), Some(rid))
}

fn query_token_app_container_sid(token: &OwnedHandle) -> Option<String> {
    let buf = query_token_var(token, TokenAppContainerSid)?;
    if buf.len() < size_of::<TOKEN_APPCONTAINER_INFORMATION>() {
        return None;
    }
    // SAFETY: `buf` begins with `TOKEN_APPCONTAINER_INFORMATION`.
    let info =
        unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()) };
    sid_to_string(info.TokenAppContainer)
}

fn query_token_privileges(token: &OwnedHandle) -> Vec<TokenPrivilege> {
    let Some(buf) = query_token_var(token, TokenPrivileges) else {
        return Vec::new();
    };
    let array_offset = offset_of!(TOKEN_PRIVILEGES, Privileges);
    if buf.len() < array_offset {
        return Vec::new();
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
    let entry_size = size_of::<LUID_AND_ATTRIBUTES>();
    let max_entries = buf.len().saturating_sub(array_offset) / entry_size;
    let count = count.min(max_entries);

    let mut privs = Vec::with_capacity(count);
    for i in 0..count {
        let off = array_offset + i * entry_size;
        // SAFETY: `off + entry_size <= buf.len()` guaranteed by `count.min(max_entries)`.
        let item = unsafe {
            std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<LUID_AND_ATTRIBUTES>())
        };
        let mut name_buf = [0u16; 128];
        let mut name_len = name_buf.len() as u32;
        // SAFETY: `item.Luid` is valid; `name_buf` has capacity `name_len`.
        let ok = unsafe {
            LookupPrivilegeNameW(null(), &item.Luid, name_buf.as_mut_ptr(), &mut name_len)
        };
        let name = if ok != 0 && name_len > 0 {
            from_wide_null(&name_buf[..(name_len as usize).min(name_buf.len())])
        } else {
            format!("LUID({}:{})", item.Luid.HighPart, item.Luid.LowPart)
        };
        let attrs = item.Attributes;
        privs.push(TokenPrivilege {
            name,
            enabled: (attrs & SE_PRIVILEGE_ENABLED) != 0,
            enabled_by_default: (attrs & SE_PRIVILEGE_ENABLED_BY_DEFAULT) != 0,
            removed: (attrs & SE_PRIVILEGE_REMOVED) != 0,
        });
    }

    privs.sort_by(|a, b| {
        b.enabled.cmp(&a.enabled).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    privs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_integrity_rids_accurately() {
        assert_eq!(IntegrityLevel::from_rid(0x0000), IntegrityLevel::Untrusted);
        assert_eq!(IntegrityLevel::from_rid(0x1000), IntegrityLevel::Low);
        assert_eq!(IntegrityLevel::from_rid(0x2000), IntegrityLevel::Medium);
        assert_eq!(IntegrityLevel::from_rid(0x2100), IntegrityLevel::MediumPlus);
        assert_eq!(IntegrityLevel::from_rid(0x3000), IntegrityLevel::High);
        assert_eq!(IntegrityLevel::from_rid(0x4000), IntegrityLevel::System);
        assert_eq!(
            IntegrityLevel::from_rid(0x5000),
            IntegrityLevel::ProtectedProcess
        );
    }

    #[test]
    fn inspects_own_process_token_completely() {
        let info = inspect_token(std::process::id()).expect("must inspect own token");
        assert!(
            info.user_name.as_deref().is_some_and(|u| !u.is_empty()),
            "user_name must resolve"
        );
        assert!(
            info.user_sid
                .as_deref()
                .is_some_and(|s| s.starts_with("S-1-")),
            "user_sid must be valid S-1-* string, got {:?}",
            info.user_sid
        );
        assert_ne!(
            info.integrity_level,
            IntegrityLevel::Unknown,
            "integrity level should resolve on current process"
        );
        assert!(info.integrity_rid.is_some());
        assert!(!info.privileges.is_empty(), "process token has privileges");
        assert_eq!(info.is_elevated, crate::win32::privilege::is_elevated());
    }

    #[test]
    fn rejects_idle_pid_cleanly() {
        assert!(inspect_token(0).unwrap_err().is_access_denied());
    }
}
