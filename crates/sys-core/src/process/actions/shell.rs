use std::io::Read as _;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM, S_FALSE, S_OK};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
    HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows_sys::core::BOOL;

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedRegKey;
use crate::win32::ntapi::nt_success;
use crate::win32::strings::{from_wide_null, to_wide_null};

/// Opens the user's configured default file manager (such as RustyFiles, Files, or Explorer)
/// at `path`, selecting the target file whenever supported.
pub fn open_file_location(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(SysError::NotFound {
            context: format!("file location '{}'", path.display()),
        });
    }

    // Respect per-user custom file manager registered under `HKCU\Software\Classes\Folder\shell\open\command`
    // (or `Directory\shell\open\command`), e.g. RustyFiles, Files, OneCommander, Directory Opus.
    if let Some(custom_exe) = detect_custom_file_manager() {
        let exe_lower = custom_exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if matches!(exe_lower.as_str(), "rustyfiles.exe" | "files.exe") {
            let select_arg = format!("/select,{}", path.display());
            Command::new(&custom_exe).arg(select_arg).spawn()?;
            return Ok(());
        }

        let target_dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new(&custom_exe).arg(target_dir).spawn()?;
        return Ok(());
    }

    // Windows Explorer uses a custom parser that requires `/select,"<path>"` (NOT `"/select,<path>"`)
    // when paths contain spaces.
    let raw_select = format!("/select,\"{}\"", path.display());
    Command::new("explorer.exe").raw_arg(raw_select).spawn()?;
    Ok(())
}

pub(super) fn detect_custom_file_manager() -> Option<PathBuf> {
    let candidates: [(HKEY, &str); 4] = [
        (
            HKEY_CURRENT_USER,
            r"Software\Classes\Folder\shell\open\command",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Classes\Directory\shell\open\command",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Classes\Folder\shell\open\command",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Classes\Directory\shell\open\command",
        ),
    ];
    for (root, subkey) in candidates {
        if let Some(cmd) = read_reg_default_command(root, subkey)
            && let Some(exe) = parse_shell_command_exe(&cmd)
        {
            let name = exe
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name != "explorer.exe" && exe.exists() {
                return Some(exe);
            }
        }
    }
    None
}

pub(super) fn read_reg_default_command(root: HKEY, subkey: &str) -> Option<String> {
    let wide = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Standard read-only registry open.
    if unsafe { RegOpenKeyExW(root, wide.as_ptr(), 0, KEY_READ, &mut raw_key) } != 0 {
        return None;
    }
    let key = OwnedRegKey::new(raw_key)?;
    let mut reg_type = 0u32;
    let mut buf = vec![0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: Null value name reads the key's `(Default)` value into `buf`.
    let rc = unsafe {
        RegQueryValueExW(
            key.raw(),
            null(),
            null(),
            &mut reg_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut bytes,
        )
    };
    if rc == 0 && (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ) {
        let count = ((bytes as usize) / 2).min(buf.len());
        let val = from_wide_null(&buf[..count]).trim().to_string();
        if !val.is_empty() {
            return Some(if reg_type == REG_EXPAND_SZ {
                expand_env_vars(&val)
            } else {
                val
            });
        }
    }
    None
}

/// Expands Windows `%VAR%` environment placeholders (used in `REG_EXPAND_SZ` shell commands).
#[must_use]
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var_name = &after[..end];
            if !var_name.is_empty()
                && let Ok(val) = std::env::var(var_name)
            {
                out.push_str(&val);
            } else {
                out.push('%');
                out.push_str(var_name);
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Extracts the executable path from a Windows shell command template like
/// `"C:\Path With Spaces\rustyfiles.exe" "%1"`.
#[must_use]
pub fn parse_shell_command_exe(command_template: &str) -> Option<PathBuf> {
    let trimmed = command_template.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw_exe = if let Some(after_quote) = trimmed.strip_prefix('"') {
        let end = after_quote.find('"')?;
        &after_quote[..end]
    } else {
        trimmed.split_whitespace().next()?
    };
    let exe_trimmed = raw_exe.trim();
    if exe_trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(exe_trimmed))
    }
}

/// Splits a user-entered "Run new task" command line into `(program, optional_arguments)`.
#[must_use]
pub fn split_command_line(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = after_quote.find('"') {
            let prog = after_quote[..end_quote].trim().to_string();
            let args = after_quote[end_quote + 1..].trim().to_string();
            if prog.is_empty() {
                None
            } else {
                Some((prog, args))
            }
        } else {
            Some((after_quote.trim().to_string(), String::new()))
        }
    } else if let Some((prog, args)) = trimmed.split_once(char::is_whitespace) {
        Some((prog.trim().to_string(), args.trim().to_string()))
    } else {
        Some((trimmed.to_string(), String::new()))
    }
}

/// Launches a program, folder, URL, or command via Win32 `ShellExecuteW` (matching Windows
/// Task Manager's "Run new task" dialog, with optional UAC elevation via `"runas"`).
pub fn run_new_task(command_line: &str, elevated: bool) -> Result<()> {
    let Some((program, args)) = split_command_line(command_line) else {
        return Err(SysError::InvalidInput(
            "Enter a program, folder, or command to run".to_string(),
        ));
    };

    let verb = to_wide_null(if elevated { "runas" } else { "open" });
    let file = to_wide_null(&program);
    let params = (!args.is_empty()).then(|| to_wide_null(&args));
    let params_ptr = params.as_ref().map_or(null(), |v| v.as_ptr());

    // SAFETY: All wide string pointers are valid NUL-terminated UTF-16 slices.
    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params_ptr,
            null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code <= 32 {
        return Err(SysError::Win32 {
            code: code.max(0) as u32,
            context: format!("ShellExecuteW('{program}')"),
        });
    }
    Ok(())
}

/// Sets or clears `WS_EX_TOPMOST` (`HWND_TOPMOST` / `HWND_NOTOPMOST`) on all visible top-level
/// windows owned by the current process.
pub fn set_current_process_windows_topmost(topmost: bool) -> Result<()> {
    struct EnumCtx {
        target_pid: u32,
        hwnds: Vec<HWND>,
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
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)) == 0 {
                ctx.hwnds.push(hwnd);
            }
        }
        1
    }

    let mut ctx = EnumCtx {
        target_pid: std::process::id(),
        hwnds: Vec::new(),
    };
    // SAFETY: Callback mutates `ctx` synchronously on this thread.
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
    }

    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    for hwnd in ctx.hwnds {
        // SAFETY: `hwnd` belongs to our own process and is a valid top-level window.
        let ok = unsafe {
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        if ok == 0 {
            return Err(SysError::last_win32("SetWindowPos(TOPMOST)"));
        }
    }
    Ok(())
}

/// Opens Windows Explorer's native File Properties sheet (`ShellExecuteExW("properties")`)
/// for `path`.
pub fn open_file_properties(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(SysError::NotFound {
            context: path.display().to_string(),
        });
    }
    let verb = to_wide_null("properties");
    let file = to_wide_null(path.as_os_str());
    // SAFETY: Initialize COM STA cleanly for shell property-sheet extensions on this thread.
    let com_hr = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let com_ok = com_hr == S_OK || com_hr == S_FALSE;

    // SAFETY: Zero-initialized `SHELLEXECUTEINFOW` with exact `cbSize` and valid UTF-16 pointers.
    let mut sei: SHELLEXECUTEINFOW = unsafe { zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_INVOKEIDLIST;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.nShow = SW_SHOWNORMAL;

    // SAFETY: `sei` points to valid nul-terminated wide strings alive across the call.
    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if com_ok {
        // SAFETY: Matches successful `CoInitializeEx` on the same thread.
        unsafe { CoUninitialize() };
    }
    if ok == 0 {
        return Err(SysError::last_win32(format!(
            "ShellExecuteExW(properties, {})",
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Builds a sanitized Google Search URL for investigating an executable/process name.
#[must_use]
pub fn google_process_search_url(process_name: &str) -> String {
    let trimmed = process_name.trim();
    let query = percent_encode_component(&format!("{trimmed} process windows"));
    format!("https://www.google.com/search?q={query}")
}

/// Builds a VirusTotal file lookup URL for a lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn virustotal_file_url(sha256_hex: &str) -> String {
    let clean: String = sha256_hex
        .trim()
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    format!("https://www.virustotal.com/gui/file/{clean}")
}

/// Opens a strictly validated `https://` URL in the user's default browser.
pub fn open_url_in_browser(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") || trimmed.len() <= "https://".len() {
        return Err(SysError::InvalidInput(
            "Only https:// URLs may be opened in the browser".to_string(),
        ));
    }
    let verb = to_wide_null("open");
    let target = to_wide_null(trimmed);
    // SAFETY: `verb` and `target` are NUL-terminated UTF-16 slices alive across `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code <= 32 {
        return Err(SysError::Win32 {
            code: code.max(0) as u32,
            context: format!("ShellExecuteW({trimmed})"),
        });
    }
    Ok(())
}

/// Streams `path` in 64 KiB chunks and returns its lowercase SHA-256 hex digest using Win32 CNG.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    struct AlgGuard(BCRYPT_ALG_HANDLE);
    impl Drop for AlgGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid algorithm handle opened by `BCryptOpenAlgorithmProvider`.
                unsafe {
                    BCryptCloseAlgorithmProvider(self.0, 0);
                }
            }
        }
    }
    struct HashGuard(BCRYPT_HASH_HANDLE);
    impl Drop for HashGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid hash handle created by `BCryptCreateHash`.
                unsafe {
                    BCryptDestroyHash(self.0);
                }
            }
        }
    }

    let mut file = std::fs::File::open(path)?;
    let mut alg: BCRYPT_ALG_HANDLE = null_mut();
    // SAFETY: Opens stateless CNG SHA-256 algorithm provider.
    let status =
        unsafe { BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, null(), 0) };
    if !nt_success(status) || alg.is_null() {
        return Err(SysError::from_ntstatus(
            status,
            "BCryptOpenAlgorithmProvider(SHA256)",
        ));
    }
    let alg_guard = AlgGuard(alg);

    let mut hash: BCRYPT_HASH_HANDLE = null_mut();
    // SAFETY: `alg_guard.0` is an open SHA-256 provider handle.
    let status = unsafe { BCryptCreateHash(alg_guard.0, &mut hash, null_mut(), 0, null(), 0, 0) };
    if !nt_success(status) || hash.is_null() {
        return Err(SysError::from_ntstatus(status, "BCryptCreateHash(SHA256)"));
    }
    let hash_guard = HashGuard(hash);

    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        // SAFETY: `hash_guard.0` is valid and `buf[..read]` is initialized.
        let status = unsafe { BCryptHashData(hash_guard.0, buf.as_ptr(), read as u32, 0) };
        if !nt_success(status) {
            return Err(SysError::from_ntstatus(status, "BCryptHashData(SHA256)"));
        }
    }

    let mut digest = [0u8; 32];
    // SAFETY: `digest` is exact 32-byte SHA-256 output buffer.
    let status =
        unsafe { BCryptFinishHash(hash_guard.0, digest.as_mut_ptr(), digest.len() as u32, 0) };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(status, "BCryptFinishHash(SHA256)"));
    }

    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}
