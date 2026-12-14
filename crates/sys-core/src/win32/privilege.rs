//! Process privilege & elevation utilities (`SeDebugPrivilege`, `is_elevated`, UAC relaunch).

use std::ffi::{OsString, c_void};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};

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
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact, SetProcessWorkingSetSizeEx};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow,
    GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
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

/// Grants any process permission to call `SetForegroundWindow` (best-effort).
///
/// Called immediately before single-instance activation forwarding or UAC elevation handoff
/// so Windows lets the target (often elevated) `rustmgr` window activate cleanly without
/// flashing in the taskbar behind other apps.
pub fn allow_any_set_foreground_window() {
    // SAFETY: `AllowSetForegroundWindow(ASFW_ANY)` has no pointer or memory preconditions.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Top-level window metadata used to pick the real application window over injected
/// Windows TSF/IME overlay windows (such as `UAC_InputIndicatorOverlayWnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowCandidate {
    hwnd: usize,
    visible: bool,
    has_owner: bool,
    ex_style: u32,
    has_title: bool,
    is_foreground: bool,
}

/// Selects the best visible, unowned, activatable application window from `candidates`.
///
/// Rejects hidden, owned, `WS_EX_TOOLWINDOW`, and `WS_EX_NOACTIVATE` windows (which
/// filters out Windows 11's visible unowned `UAC_InputIndicatorOverlayWnd` and
/// `UAC Input Indicator` overlays that sit higher in Z-order than the app window).
fn select_best_main_window(candidates: &[WindowCandidate]) -> Option<usize> {
    let mut best: Option<(u8, usize)> = None;
    for c in candidates {
        if !c.visible
            || c.has_owner
            || (c.ex_style & WS_EX_TOOLWINDOW) != 0
            || (c.ex_style & WS_EX_NOACTIVATE) != 0
        {
            continue;
        }
        let is_app_window = (c.ex_style & WS_EX_APPWINDOW) != 0;
        let rank = match (c.is_foreground, is_app_window, c.has_title) {
            (true, true, _) => 4,
            (true, false, _) => 3,
            (false, true, true) => 2,
            (false, true, false) | (false, false, true) => 1,
            (false, false, false) => 0,
        };
        if best.is_none_or(|(best_rank, _)| rank > best_rank) {
            best = Some((rank, c.hwnd));
        }
    }
    best.map(|(_, hwnd)| hwnd)
}

static CACHED_MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

/// Scans top-level windows belonging to the current process for the primary visible, unowned,
/// activatable application window, or returns `null_mut()` when running headless.
fn scan_current_process_main_window() -> HWND {
    struct EnumCtx {
        target_pid: u32,
        foreground: HWND,
        candidates: Vec<WindowCandidate>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `EnumCtx` alive for the duration of `EnumWindows`.
        let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` is supplied by Windows `EnumWindows`.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == ctx.target_pid {
            // SAFETY: Read-only Win32 window queries on our own process's window.
            let visible = unsafe { IsWindowVisible(hwnd) } != 0;
            let has_owner = !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            let has_title = unsafe { GetWindowTextLengthW(hwnd) } > 0;
            ctx.candidates.push(WindowCandidate {
                hwnd: hwnd as usize,
                visible,
                has_owner,
                ex_style,
                has_title,
                is_foreground: hwnd == ctx.foreground,
            });
        }
        1
    }

    let mut ctx = EnumCtx {
        target_pid: std::process::id(),
        // SAFETY: `GetForegroundWindow` has no preconditions.
        foreground: unsafe { GetForegroundWindow() },
        candidates: Vec::new(),
    };
    // SAFETY: Callback mutates `ctx` synchronously on this thread.
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
    }
    select_best_main_window(&ctx.candidates).map_or(null_mut(), |addr| addr as HWND)
}

/// Returns the cached primary application `HWND` for the current process, validating it via
/// `IsWindow` and re-scanning with `EnumWindows` only when unset or destroyed.
fn find_current_process_main_window() -> HWND {
    let raw = CACHED_MAIN_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        let hwnd = raw as HWND;
        // SAFETY: `IsWindow` safely validates whether `hwnd` is still an existing Win32 window.
        if unsafe { IsWindow(hwnd) } != 0 {
            let mut pid = 0u32;
            // SAFETY: `hwnd` is a valid existing window handle.
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid == std::process::id() {
                return hwnd;
            }
        }
        CACHED_MAIN_HWND.store(0, Ordering::Relaxed);
    }

    let hwnd = scan_current_process_main_window();
    if !hwnd.is_null() {
        CACHED_MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);
    }
    hwnd
}

/// Returns `true` when the current process's primary application window is currently minimized
/// (`IsIconic`), using the O(1) cached `HWND`.
#[must_use]
pub fn is_current_process_main_window_iconic() -> bool {
    let hwnd = find_current_process_main_window();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `hwnd` belongs to our own process and was validated with `IsWindow`.
    unsafe { IsIconic(hwnd) != 0 }
}

/// Returns `true` when the current process's primary application window is currently visible
/// (`IsWindowVisible`), using the O(1) cached `HWND`.
#[must_use]
pub fn is_current_process_main_window_visible() -> bool {
    let hwnd = find_current_process_main_window();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `hwnd` belongs to our own process and was validated with `IsWindow`.
    unsafe { IsWindowVisible(hwnd) != 0 }
}

/// Compacts the process default heap and trims the working set of the current process
/// so freed Rust allocations are returned to the OS immediately on minimize/idle transitions.
pub fn trim_process_working_set() {
    // SAFETY: `GetProcessHeap` returns the default process heap (or null on failure);
    // `HeapCompact` safely coalesces free blocks.
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            HeapCompact(heap, 0);
        }
        let current = GetCurrentProcess();
        K32EmptyWorkingSet(current);
        SetProcessWorkingSetSizeEx(current, usize::MAX, usize::MAX, 0);
    }
}

/// Hides the current process's primary window from the taskbar (used when minimizing to tray).
pub fn hide_current_process_main_window() -> bool {
    let hwnd = find_current_process_main_window();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `hwnd` belongs to our own process and is valid.
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
    true
}

/// Shows, un-minimizes, and foregrounds the current process's main application window
/// (works even when hidden in the system tray).
pub fn restore_current_process_main_window() -> bool {
    struct EnumAnyCtx {
        target_pid: u32,
        foreground: HWND,
        candidates: Vec<WindowCandidate>,
    }

    unsafe extern "system" fn enum_any_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `EnumAnyCtx` alive during `EnumWindows`.
        let ctx = unsafe { &mut *(lparam as *mut EnumAnyCtx) };
        let mut pid = 0u32;
        // SAFETY: Read-only Win32 query on enumerated window handle.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == ctx.target_pid {
            // SAFETY: Read-only Win32 queries on our own process window.
            let has_owner = !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            let has_title = unsafe { GetWindowTextLengthW(hwnd) } > 0;
            // Treat our hidden main app window (non-toolwindow, titled, unowned) as restorable.
            ctx.candidates.push(WindowCandidate {
                hwnd: hwnd as usize,
                visible: true,
                has_owner,
                ex_style,
                has_title,
                is_foreground: hwnd == ctx.foreground,
            });
        }
        1
    }

    let mut hwnd = find_current_process_main_window();
    if hwnd.is_null() {
        let mut ctx = EnumAnyCtx {
            target_pid: std::process::id(),
            // SAFETY: `GetForegroundWindow` has no preconditions.
            foreground: unsafe { GetForegroundWindow() },
            candidates: Vec::new(),
        };
        // SAFETY: Synchronous callback populates `ctx`.
        unsafe {
            EnumWindows(Some(enum_any_cb), (&mut ctx as *mut EnumAnyCtx) as LPARAM);
        }
        hwnd = select_best_main_window(&ctx.candidates).map_or(null_mut(), |addr| addr as HWND);
        if !hwnd.is_null() {
            CACHED_MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);
        }
    }
    if hwnd.is_null() {
        return false;
    }

    // SAFETY: `hwnd` belongs to our own process and is valid.
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
    true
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
        allow_any_set_foreground_window();
        return Ok(ElevationOutcome::Launched);
    }

    // SAFETY: Reads immediate thread-local Win32 error after `ShellExecuteExW`.
    let mut err = unsafe { GetLastError() };
    if err == 0 {
        let hinst = sei.hInstApp as usize;
        if hinst > 0 && hinst <= 32 {
            err = hinst as u32;
        }
    }
    classify_elevation_win32_error(err, "ShellExecuteExW(runas)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win32::handle::OwnedLocalAlloc;
    use crate::win32::strings::from_wide_ptr;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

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

    #[test]
    fn select_best_main_window_ignores_windows_ime_and_uac_overlay_windows() {
        // Mirrors the exact live Windows 11 EnumWindows Z-order observed on rustmgr.exe:
        // Windows TSF/Input Indicator overlays sit above `Zed::Window` with `visible=true`
        // and `owner=null`, distinguished by `WS_EX_NOACTIVATE` (0x0800_0000).
        let candidates = [
            // Touch Tooltip Window (hidden, owned, toolwindow + noactivate)
            WindowCandidate {
                hwnd: 0x1001,
                visible: false,
                has_owner: true,
                ex_style: 0x0828_00A8,
                has_title: true,
                is_foreground: false,
            },
            // UAC_InputIndicatorOverlayWnd (visible, unowned, WS_EX_NOACTIVATE | WS_EX_TOPMOST)
            WindowCandidate {
                hwnd: 0x1002,
                visible: true,
                has_owner: false,
                ex_style: 0x0820_0008,
                has_title: false,
                is_foreground: false,
            },
            // UAC Input Indicator (visible, unowned, WS_EX_NOACTIVATE | WS_EX_TOPMOST)
            WindowCandidate {
                hwnd: 0x1003,
                visible: true,
                has_owner: false,
                ex_style: 0x0808_0028,
                has_title: false,
                is_foreground: false,
            },
            // Real GPUI Zed::Window (visible, unowned, WS_EX_APPWINDOW, titled)
            WindowCandidate {
                hwnd: 0x2000,
                visible: true,
                has_owner: false,
                ex_style: 0x0024_0100,
                has_title: true,
                is_foreground: false,
            },
        ];
        assert_eq!(select_best_main_window(&candidates), Some(0x2000));

        // Foreground window wins over non-foreground app window.
        let with_fg = [
            WindowCandidate {
                hwnd: 0x2000,
                visible: true,
                has_owner: false,
                ex_style: WS_EX_APPWINDOW,
                has_title: true,
                is_foreground: false,
            },
            WindowCandidate {
                hwnd: 0x3000,
                visible: true,
                has_owner: false,
                ex_style: WS_EX_APPWINDOW,
                has_title: true,
                is_foreground: true,
            },
        ];
        assert_eq!(select_best_main_window(&with_fg), Some(0x3000));

        // Only overlays/hidden/tool windows -> returns None cleanly.
        assert_eq!(select_best_main_window(&candidates[..3]), None);
    }

    #[test]
    fn format_windows_command_args_roundtrips_through_win32_command_line_to_argv() {
        let original = vec![
            "--elevated-handoff".to_string(),
            "--no-shift-bypass".to_string(),
            "--tab=services".to_string(),
            "".to_string(),
            "two words\twith tab".to_string(),
            r"C:\Program Files\Папка\".to_string(),
            r#"say "hello" \\"world\\""#.to_string(),
            r"plain\trailing\slash\".to_string(),
        ];
        let cmdline = format!("rustmgr.exe {}", format_windows_command_args(&original));
        let wide = to_wide_null(&cmdline);
        let mut argc = 0i32;
        // SAFETY: `wide` is NUL-terminated UTF-16; returned pointer is freed via `OwnedLocalAlloc`.
        let argv = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut argc) };
        let _guard = OwnedLocalAlloc::new(argv.cast::<c_void>())
            .expect("CommandLineToArgvW must return non-null argv");
        assert_eq!(argc as usize, original.len() + 1);

        let mut parsed = Vec::with_capacity(original.len());
        for idx in 1..(argc as usize) {
            // SAFETY: `idx < argc` is within the `CommandLineToArgvW` array bounds.
            let ptr = unsafe { *argv.add(idx) };
            // SAFETY: Each element is a NUL-terminated UTF-16 string.
            parsed.push(unsafe { from_wide_ptr(ptr) });
        }
        assert_eq!(parsed, original);
    }

    #[test]
    fn trim_process_working_set_and_window_queries_run_safely() {
        trim_process_working_set();
        let _ = is_current_process_main_window_iconic();
        let _ = is_current_process_main_window_visible();
    }
}
