use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, SECURITY_ATTRIBUTES,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenSessionId, TokenUser,
};
use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::win32::handle::{OwnedHandle, OwnedLocalAlloc};
use crate::win32::strings::{from_wide_ptr, to_wide_null};

/// Security attributes granting access to `SYSTEM`, `Administrators`, and the current user SID,
/// plus a Medium mandatory integrity label (`S:(ML;;NW;;;ME)`) whenever the current token runs at
/// Medium integrity or higher.
///
/// When an elevated (`High` IL) `rustmgr` instance owns the single-instance mutex and IPC pipe,
/// a later non-elevated (`Medium` IL) launch by the same user can still detect the primary
/// instance and forward `Activate` without spawning a duplicate window, while Low-IL /
/// AppContainer sandboxes and other non-admin users remain blocked.
pub(super) struct SameUserSecurityAttributes {
    _sd: OwnedLocalAlloc,
    pub(super) attrs: SECURITY_ATTRIBUTES,
}

impl SameUserSecurityAttributes {
    pub(super) fn for_current_user() -> Option<Self> {
        let user_sid = current_user_sid_string()?;
        let include_medium_label = current_token_integrity_rid()
            .is_none_or(|rid| rid >= SECURITY_MANDATORY_MEDIUM_RID as u32);
        let sddl = build_same_user_sddl(&user_sid, include_medium_label);
        let wide_sddl = to_wide_null(&sddl);
        let mut sd: *mut c_void = null_mut();
        // SAFETY: `wide_sddl` is NUL-terminated UTF-16; `sd` receives a LocalAlloc'd descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        let sd_guard = OwnedLocalAlloc::new(sd)?;
        Some(Self {
            attrs: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
            _sd: sd_guard,
        })
    }

    pub(super) fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attrs
    }
}

pub(super) fn build_same_user_sddl(user_sid: &str, include_medium_label: bool) -> String {
    if include_medium_label {
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})S:(ML;;NW;;;ME)")
    } else {
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})")
    }
}

pub(super) fn open_current_process_query_token() -> Option<OwnedHandle> {
    let mut raw_token = null_mut();
    // SAFETY: `GetCurrentProcess` pseudo-handle is always valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return None;
    }
    OwnedHandle::new(raw_token)
}

pub(super) fn current_session_id() -> Option<u32> {
    let token = open_current_process_query_token()?;
    let mut session_id = 0u32;
    let mut ret_len = 0u32;
    // SAFETY: `session_id` matches `TokenSessionId` (`u32`) layout and size.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenSessionId,
            (&mut session_id as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
    };
    (ok != 0).then_some(session_id)
}

pub(super) fn current_token_integrity_rid() -> Option<u32> {
    let token = open_current_process_query_token()?;
    let mut needed = 0u32;
    // SAFETY: Queries required buffer size for `TokenIntegrityLevel`.
    unsafe {
        GetTokenInformation(token.raw(), TokenIntegrityLevel, null_mut(), 0, &mut needed);
    }
    if (needed as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
        return None;
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: `buf` holds a Windows-populated `TOKEN_MANDATORY_LABEL`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>())).Label.Sid };
    if sid.is_null() {
        return None;
    }
    // SAFETY: `sid` is a valid mandatory integrity SID inside `buf`.
    let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
    if count_ptr.is_null() {
        return None;
    }
    // SAFETY: `count_ptr` points to the sub-authority count byte of `sid`.
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    // SAFETY: Last sub-authority of an integrity SID is its RID (e.g. 0x2000 for Medium).
    let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    // SAFETY: `rid_ptr` points to a valid `u32` sub-authority inside `sid`.
    Some(unsafe { *rid_ptr })
}

pub(super) fn current_user_sid_string() -> Option<String> {
    let token = open_current_process_query_token()?;

    let mut needed = 0u32;
    // SAFETY: First call queries the required byte length for `TokenUser`.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return None;
    }

    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }

    // SAFETY: `buf` is 8-byte aligned and holds a Windows-populated `TOKEN_USER`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    if sid.is_null() {
        return None;
    }

    let mut wide_ptr: *mut u16 = null_mut();
    // SAFETY: `sid` points into `buf` and is a valid Win32 SID.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) } == 0 {
        return None;
    }
    let _sid_guard = OwnedLocalAlloc::new(wide_ptr.cast::<c_void>())?;
    // SAFETY: `wide_ptr` is a NUL-terminated UTF-16 string allocated by `ConvertSidToStringSidW`.
    let sid_str = unsafe { from_wide_ptr(wide_ptr) };
    (!sid_str.is_empty()).then_some(sid_str)
}
