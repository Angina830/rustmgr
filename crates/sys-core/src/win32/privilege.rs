//! Process privilege & elevation utilities (`SeDebugPrivilege`, `is_elevated`, UAC relaunch).

use std::ffi::{OsString, c_void};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_NOT_ALL_ASSIGNED, GetLastError, HWND, LPARAM, LUID, S_FALSE, S_OK,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenElevation,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, SW_SHOWNORMAL,
};
use windows_sys::core::BOOL;

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::to_wide_null;

/// Outcome of requesting UAC elevation for the current executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationOutcome {
    /// The current process already runs with Administrator privileges; no relaunch was needed.
    AlreadyElevated,
    /// The user approved the UAC prompt and the elevated process was launched.
    Launched,
    /// The user declined or dismissed the UAC prompt (`ERROR_CANCELLED`).
    Cancelled,
}

/// RAII guard for apartment-threaded COM initialization required by `ShellExecuteExW`.
struct ComInitGuard {
    should_uninit: bool,
}

impl ComInitGuard {
    fn initialize() -> Self {
        // SAFETY: Standard per-thread COM apartment initialization for ShellExecuteExW.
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

/// Strips Win32 verbatim extended-length path prefixes (`\\?\` and `\\?\UNC\`) that
/// `ShellExecuteExW` may reject, while preserving arbitrary Unicode / UTF-16 paths losslessly.
#[must_use]
pub fn normalize_shell_exe_path(path: &Path) -> PathBuf {
    const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const UNC_PREFIX: [u16; 4] = [b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16];
    const UNC_PREFIX_LOWER: [u16; 4] = [b'u' as u16, b'n' as u16, b'c' as u16, b'\\' as u16];

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if let Some(rest) = wide.strip_prefix(&VERBATIM_PREFIX) {
        if rest.len() >= 4
            && rest[..4]
                .iter()
                .zip(UNC_PREFIX.iter().zip(UNC_PREFIX_LOWER.iter()))
                .all(|(&c, (&u, &l))| c == u || c == l)
        {
            let mut unc = Vec::with_capacity(rest.len());
            unc.push(b'\\' as u16);
            unc.push(b'\\' as u16);
            unc.extend_from_slice(&rest[4..]);
            return PathBuf::from(OsString::from_wide(&unc));
        }
        // Only strip `\\?\` for drive-letter paths (e.g. `\\?\C:\...`), leaving device paths intact.
        if rest.len() >= 2 && rest[1] == b':' as u16 {
            return PathBuf::from(OsString::from_wide(rest));
        }
    }
    path.to_path_buf()
}

/// Formats CLI arguments into a Windows `lpParameters` string compatible with `CommandLineToArgvW`
/// and Rust's `std::env::args()`.
#[must_use]
pub fn format_windows_command_args(args: &[String]) -> String {
    let mut out = String::new();
    for (idx, arg) in args.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if arg.is_empty() {
            out.push_str("\"\"");
            continue;
        }
        let needs_quotes = arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"'));
        if !needs_quotes {
            out.push_str(arg);
            continue;
        }
        out.push('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..(backslashes * 2 + 1) {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push(ch);
                }
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
    }
    out
}

fn os_str_to_wide_null(s: &std::ffi::OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_wide().collect();
    wide.push(0);
    wide
}

fn classify_elevation_win32_error(code: u32, context: &str) -> Result<ElevationOutcome> {
    if code == ERROR_CANCELLED {
        Ok(ElevationOutcome::Cancelled)
    } else {
        Err(SysError::from_win32(code, context))
    }
}

/// Finds the primary visible, unowned top-level window belonging to the current process,
/// or returns `null_mut()` when running headless. Used as `SHELLEXECUTEINFOW.hwnd` so the
/// Windows UAC consent prompt appears centered and focused on the active monitor.
fn find_current_process_main_window() -> HWND {
    struct EnumCtx {
        target_pid: u32,
        found: HWND,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `EnumCtx` alive for the duration of `EnumWindows`.
        let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` is supplied by Windows `EnumWindows`.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == ctx.target_pid
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        {
            ctx.found = hwnd;
            return 0;
        }
        1
    }

    let mut ctx = EnumCtx {
        target_pid: std::process::id(),
        found: null_mut(),
    };
    // SAFETY: Callback mutates `ctx` synchronously on this thread.
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
    }
    ctx.found
}

/// Relaunches the current executable with UAC Administrator elevation (`ShellExecuteExW` with
/// `"runas"` verb).
///
/// Must be called from a background thread, as `ShellExecuteExW` blocks while the UAC consent
/// prompt is displayed.
///
/// - Returns [`ElevationOutcome::AlreadyElevated`] without prompting if already elevated.
/// - Returns [`ElevationOutcome::Cancelled`] if the user dismisses or declines UAC (`ERROR_CANCELLED`).
/// - Returns [`ElevationOutcome::Launched`] once the elevated process has been spawned.
pub fn relaunch_current_exe_elevated(args: &[String]) -> Result<ElevationOutcome> {
    if is_elevated() {
        return Ok(ElevationOutcome::AlreadyElevated);
    }

    let raw_exe = std::env::current_exe()?;
    let exe = normalize_shell_exe_path(&raw_exe);
    if !exe.exists() {
        return Err(SysError::NotFound {
            context: format!("current executable '{}'", exe.display()),
        });
    }

    let _com = ComInitGuard::initialize();

    let verb = to_wide_null("runas");
    let file = os_str_to_wide_null(exe.as_os_str());
    let params_str = format_windows_command_args(args);
    let params_wide = (!params_str.is_empty()).then(|| to_wide_null(&params_str));
    let dir_wide = exe.parent().map(|p| os_str_to_wide_null(p.as_os_str()));

    // SAFETY: `SHELLEXECUTEINFOW` is a plain Win32 C struct where zero-initialization is valid;
    // all string pointers remain valid for the duration of the synchronous `ShellExecuteExW` call.
    let mut sei: SHELLEXECUTEINFOW = unsafe { zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    sei.hwnd = find_current_process_main_window();
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = params_wide.as_ref().map_or(null(), |v| v.as_ptr());
    sei.lpDirectory = dir_wide.as_ref().map_or(null(), |v| v.as_ptr());
    sei.nShow = SW_SHOWNORMAL;

    // SAFETY: `sei` is properly sized and initialized with valid NUL-terminated UTF-16 pointers.
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok != 0 {
        return Ok(ElevationOutcome::Launched);
    }

    // SAFETY: Reads immediate thread-local Win32 error after `ShellExecuteExW`.
    let err = unsafe { GetLastError() };
    classify_elevation_win32_error(err, "ShellExecuteExW(runas)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};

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

    #[test]
    fn normalize_shell_exe_path_strips_verbatim_prefixes_cleanly() {
        assert_eq!(
            normalize_shell_exe_path(Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe")),
            PathBuf::from(r"C:\Program Files\rustmgr\rustmgr.exe")
        );
        assert_eq!(
            normalize_shell_exe_path(Path::new(r"\\?\UNC\server\share\rustmgr.exe")),
            PathBuf::from(r"\\server\share\rustmgr.exe")
        );
        assert_eq!(
            normalize_shell_exe_path(Path::new(r"\\?\unc\server\share\Папка\rustmgr.exe")),
            PathBuf::from(r"\\server\share\Папка\rustmgr.exe")
        );
        assert_eq!(
            normalize_shell_exe_path(Path::new(r"C:\Users\тест\rustmgr.exe")),
            PathBuf::from(r"C:\Users\тест\rustmgr.exe")
        );
        // Non-drive device path remains untouched.
        assert_eq!(
            normalize_shell_exe_path(Path::new(r"\\?\Volume{1234}\rustmgr.exe")),
            PathBuf::from(r"\\?\Volume{1234}\rustmgr.exe")
        );
    }

    #[test]
    fn format_windows_command_args_handles_spaces_quotes_backslashes_and_empty() {
        assert_eq!(format_windows_command_args(&[]), "");
        assert_eq!(
            format_windows_command_args(&[
                "--elevated-handoff".to_string(),
                "--no-shift-bypass".to_string(),
                "--tab=services".to_string(),
            ]),
            "--elevated-handoff --no-shift-bypass --tab=services"
        );
        assert_eq!(
            format_windows_command_args(&[
                "".to_string(),
                "two words".to_string(),
                r"C:\Program Files\".to_string(),
                r#"say "hi""#.to_string(),
                r#"a\"b"#.to_string(),
            ]),
            r#""" "two words" "C:\Program Files\\" "say \"hi\"" "a\\\"b""#
        );
    }

    #[test]
    fn classify_elevation_error_distinguishes_uac_cancel_from_real_errors() {
        assert_eq!(
            classify_elevation_win32_error(ERROR_CANCELLED, "ShellExecuteExW")
                .expect("cancel should map to Cancelled outcome"),
            ElevationOutcome::Cancelled
        );
        assert!(
            classify_elevation_win32_error(ERROR_ACCESS_DENIED, "ShellExecuteExW")
                .unwrap_err()
                .is_access_denied()
        );
        assert!(
            classify_elevation_win32_error(ERROR_FILE_NOT_FOUND, "ShellExecuteExW")
                .unwrap_err()
                .is_not_found()
        );
    }
}
