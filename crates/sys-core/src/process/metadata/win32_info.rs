use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use crate::process::types::ProcessMetadata;
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::{from_wide_null, from_wide_ptr, to_wide_null};

fn open_for_query(pid: u32) -> Option<OwnedHandle> {
    if matches!(pid, 0 | 4) {
        return None;
    }
    // SAFETY: Read-only access for a short-lived metadata lookup.
    OwnedHandle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
}

/// Read both fields from the same process, even if Windows reuses the PID mid-query.
/// A failed account lookup must not discard a readable image path, or vice versa.
pub(super) fn query_process_identity(pid: u32) -> (Option<PathBuf>, Option<String>, Option<bool>) {
    let process = open_for_query(pid);
    let path = process.as_ref().and_then(exe_path_from_handle);
    let (username, elevated) = account_from_handle(pid, process.as_ref());
    (path, username, elevated)
}

/// Queries the Windows account username (e.g. `"zakur"` or `"SYSTEM"`) owning `pid`.
#[must_use]
pub fn query_process_username(pid: u32) -> Option<String> {
    query_process_account_info(pid).0
}

/// Queries the Windows account username and token elevation status (`TokenElevation`) for
/// `pid` in a single `OpenProcessToken(TOKEN_QUERY)` pass.
#[must_use]
pub fn query_process_account_info(pid: u32) -> (Option<String>, Option<bool>) {
    account_from_handle(pid, open_for_query(pid).as_ref())
}

fn account_from_handle(pid: u32, process: Option<&OwnedHandle>) -> (Option<String>, Option<bool>) {
    if pid == 0 || pid == 4 {
        return (Some("SYSTEM".to_string()), Some(true));
    }
    let Some(proc_handle) = process else {
        return (None, None);
    };

    let mut raw_token = null_mut();
    // SAFETY: Valid owned process handle; `raw_token` is output storage.
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return (None, None);
    }
    let Some(token) = OwnedHandle::new(raw_token) else {
        return (None, None);
    };

    let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut elev_len = 0u32;
    // SAFETY: `elev` is stack-allocated `TOKEN_ELEVATION` with matching byte size.
    let elevated = if unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&raw mut elev).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut elev_len,
        )
    } != 0
        && (elev_len as usize) >= size_of::<TOKEN_ELEVATION>()
    {
        Some(elev.TokenIsElevated != 0)
    } else {
        None
    };

    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size for `TokenUser`.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 64 * 1024 {
        return (None, elevated);
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` has exact byte capacity `needed`.
    if unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return (None, elevated);
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return (None, elevated);
    }
    // SAFETY: `buf` begins with a valid `TOKEN_USER` structure populated by Windows.
    let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let sid = token_user.User.Sid;
    if sid.is_null() {
        return (None, elevated);
    }

    let mut name_buf = [0u16; 128];
    let mut name_len = name_buf.len() as u32;
    let mut domain_buf = [0u16; 128];
    let mut domain_len = domain_buf.len() as u32;
    let mut sid_use: SID_NAME_USE = 0;
    // SAFETY: `sid` points into `buf`; output buffers have exact lengths `name_len` and `domain_len`.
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
        return (None, elevated);
    }
    let account = from_wide_null(&name_buf[..(name_len as usize).min(name_buf.len())]);
    let username = if account.is_empty() {
        None
    } else {
        Some(account)
    };
    (username, elevated)
}

/// Queries the full Win32 executable path of `pid` using `PROCESS_QUERY_LIMITED_INFORMATION`.
#[must_use]
pub fn query_process_exe_path(pid: u32) -> Option<PathBuf> {
    exe_path_from_handle(&open_for_query(pid)?)
}

fn exe_path_from_handle(handle: &OwnedHandle) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid writable UTF-16 memory of `len` elements.
    let ok = unsafe { QueryFullProcessImageNameW(handle.raw(), 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    let path_str = String::from_utf16_lossy(&buf[..len as usize]);
    Some(PathBuf::from(path_str))
}

/// Reads standard PE version strings (`FileDescription`, `CompanyName`, `ProductName`, `FileVersion`).
#[must_use]
pub fn query_version_info(path: &Path) -> ProcessMetadata {
    let mut meta = ProcessMetadata::default();
    let wide_path = to_wide_null(path);

    let mut dummy = 0u32;
    // SAFETY: `wide_path` is NUL-terminated UTF-16.
    let size = unsafe { GetFileVersionInfoSizeW(wide_path.as_ptr(), &mut dummy) };
    if size == 0 {
        return meta;
    }

    let mut data = vec![0u8; size as usize];
    // SAFETY: `data` has exact byte capacity `size`.
    let ok = unsafe {
        GetFileVersionInfoW(
            wide_path.as_ptr(),
            0,
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
    };
    if ok == 0 {
        return meta;
    }

    // Discover preferred (language, codepage) pairs from `\VarFileInfo\Translation`.
    let mut lang_codepages: Vec<(u16, u16)> = Vec::new();
    let trans_query = to_wide_null(r"\VarFileInfo\Translation");
    let mut trans_ptr: *mut c_void = null_mut();
    let mut trans_len = 0u32;
    // SAFETY: `data` holds the version resource block returned by `GetFileVersionInfoW`.
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            trans_query.as_ptr(),
            &mut trans_ptr,
            &mut trans_len,
        )
    } != 0
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        let pairs = (trans_len as usize) / 4;
        // SAFETY: `trans_ptr` points into `data` with at least `pairs * 2` u16 values.
        let slice = unsafe { std::slice::from_raw_parts(trans_ptr.cast::<u16>(), pairs * 2) };
        for &[lang, cp] in slice.as_chunks::<2>().0 {
            lang_codepages.push((lang, cp));
        }
    }
    // Common fallbacks (US English Unicode, Multilingual, neutral).
    lang_codepages.push((0x0409, 0x04B0));
    lang_codepages.push((0x0409, 0x04E4));
    lang_codepages.push((0x0409, 0x0000));

    let read_field = |field: &str| -> Option<String> {
        for &(lang, cp) in &lang_codepages {
            let sub_block = to_wide_null(format!(r"\StringFileInfo\{lang:04X}{cp:04X}\{field}"));
            let mut val_ptr: *mut c_void = null_mut();
            let mut val_len = 0u32;
            // SAFETY: `data` is a valid version info block; `sub_block` is NUL-terminated.
            let found = unsafe {
                VerQueryValueW(
                    data.as_ptr().cast::<c_void>(),
                    sub_block.as_ptr(),
                    &mut val_ptr,
                    &mut val_len,
                )
            };
            if found != 0 && !val_ptr.is_null() && val_len > 0 {
                // SAFETY: `val_ptr` points to a NUL-terminated UTF-16 string inside `data`.
                let s = unsafe { from_wide_ptr(val_ptr.cast::<u16>()) };
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    };

    meta.file_description = read_field("FileDescription");
    meta.company_name = read_field("CompanyName");
    meta.product_name = read_field("ProductName");
    meta.file_version = read_field("FileVersion");
    meta
}
