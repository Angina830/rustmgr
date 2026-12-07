//! On-demand process minidump export via dynamically loaded `dbghelp.dll` (`MiniDumpWriteDump`).
//!
//! `dbghelp.dll` is loaded with `LoadLibraryW` only when a dump is explicitly requested
//! and unloaded via an RAII `FreeLibrary` guard immediately upon completion — keeping zero
//! static dependency and zero baseline RAM overhead during normal monitoring.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FreeLibrary, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, HMODULE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
    GetFileSizeEx,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};
use windows_sys::core::BOOL;

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::to_wide_null;

// `MINIDUMP_TYPE` bitflags from Windows `minidumpapiset.h`.
const MINI_DUMP_NORMAL: u32 = 0x0000_0000;
const MINI_DUMP_WITH_FULL_MEMORY: u32 = 0x0000_0002;
const MINI_DUMP_WITH_HANDLE_DATA: u32 = 0x0000_0004;
const MINI_DUMP_WITH_UNLOADED_MODULES: u32 = 0x0000_0020;
const MINI_DUMP_WITH_FULL_MEMORY_INFO: u32 = 0x0000_0800;
const MINI_DUMP_WITH_THREAD_INFO: u32 = 0x0000_1000;

/// HRESULT `E_ACCESSDENIED` (`0x80070005`), which `MiniDumpWriteDump` often sets via `SetLastError`.
const HRESULT_E_ACCESSDENIED: u32 = 0x8007_0005;

/// `dbghelp.dll` functions are documented by Microsoft as single-threaded across a process.
static DBGHELP_LOCK: Mutex<()> = Mutex::new(());

type MiniDumpWriteDumpFn = unsafe extern "system" fn(
    h_process: HANDLE,
    process_id: u32,
    h_file: HANDLE,
    dump_type: u32,
    exception_param: *const c_void,
    user_stream_param: *const c_void,
    callback_param: *const c_void,
) -> BOOL;

/// Granularity of a process dump written by [`write_process_minidump`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DumpKind {
    /// Lightweight diagnostic dump (stacks, threads, handle data, unloaded modules).
    Mini,
    /// Full memory dump including all accessible committed pages and memory region metadata.
    Full,
}

impl DumpKind {
    /// Returns the exact Win32 `MINIDUMP_TYPE` flags for this dump kind.
    #[must_use]
    pub const fn minidump_flags(self) -> u32 {
        match self {
            Self::Mini => {
                MINI_DUMP_NORMAL
                    | MINI_DUMP_WITH_HANDLE_DATA
                    | MINI_DUMP_WITH_UNLOADED_MODULES
                    | MINI_DUMP_WITH_THREAD_INFO
            }
            Self::Full => {
                MINI_DUMP_WITH_FULL_MEMORY
                    | MINI_DUMP_WITH_HANDLE_DATA
                    | MINI_DUMP_WITH_UNLOADED_MODULES
                    | MINI_DUMP_WITH_THREAD_INFO
                    | MINI_DUMP_WITH_FULL_MEMORY_INFO
            }
        }
    }

    /// Short filename tag (`"mini"` or `"full"`).
    #[must_use]
    pub const fn file_tag(self) -> &'static str {
        match self {
            Self::Mini => "mini",
            Self::Full => "full",
        }
    }
}

/// Outcome returned by [`write_process_minidump`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpResult {
    pub path: PathBuf,
    pub bytes_written: u64,
    pub kind: DumpKind,
}

/// RAII wrapper for dynamically loaded DLLs (`LoadLibraryW` / `FreeLibrary`).
struct OwnedLibrary(HMODULE);

impl OwnedLibrary {
    fn load_system_dbghelp() -> Result<Self> {
        // Resolve `%SystemRoot%\System32\dbghelp.dll` first so a DLL planted in CWD can never
        // hijack dump generation; fall back to plain `"dbghelp.dll"` if `GetSystemDirectoryW` fails.
        if let Some(sys_dir) = system32_dir() {
            let full = sys_dir.join("dbghelp.dll");
            let wide = to_wide_null(&full);
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path.
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if !module.is_null() {
                return Ok(Self(module));
            }
        }

        let wide = to_wide_null("dbghelp.dll");
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 DLL name.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return Err(SysError::last_win32("LoadLibraryW(dbghelp.dll)"));
        }
        Ok(Self(module))
    }

    fn resolve_minidump_write_dump(&self) -> Result<MiniDumpWriteDumpFn> {
        // SAFETY: `self.0` is a loaded `dbghelp.dll` module; symbol name is NUL-terminated ASCII.
        let proc = unsafe { GetProcAddress(self.0, c"MiniDumpWriteDump".as_ptr().cast::<u8>()) };
        let Some(func) = proc else {
            return Err(SysError::last_win32("GetProcAddress(MiniDumpWriteDump)"));
        };
        // SAFETY: `MiniDumpWriteDump` matches `MiniDumpWriteDumpFn` on Windows x86/x64 (`extern "system"`).
        let typed: MiniDumpWriteDumpFn = unsafe { std::mem::transmute(func) };
        Ok(typed)
    }
}

impl Drop for OwnedLibrary {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was loaded by `LoadLibraryW` and is owned exclusively by `self`.
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
}

/// Sanitizes a process name for safe inclusion in a `.dmp` filename, keeping only ASCII
/// alphanumeric characters, `_`, `-`, and `.` while eliminating path traversal sequences.
#[must_use]
pub fn sanitize_dump_name(process_name: &str) -> String {
    let mut out = String::with_capacity(process_name.len().min(64));
    let mut prev_dot = false;

    for ch in process_name.chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            prev_dot = false;
        } else if ch == '.' {
            // Collapse consecutive dots so `..` can never appear.
            if !prev_dot && !out.is_empty() {
                out.push('.');
                prev_dot = true;
            }
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
            prev_dot = false;
        }
    }

    let trimmed = out.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if trimmed.is_empty() {
        "process".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Computes the default destination path for a process dump:
/// `<Desktop>\rustmgr-dumps\<sanitized>_pid<pid>_<mini|full>_<unix_ts>.dmp`,
/// falling back to `%LOCALAPPDATA%\rustmgr\dumps` if Desktop is unavailable.
#[must_use]
pub fn default_dump_path(process_name: &str, pid: u32, kind: DumpKind) -> PathBuf {
    let base_dir = default_dump_directory();
    let sanitized = sanitize_dump_name(process_name);
    let unix_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let file_name = format!("{sanitized}_pid{pid}_{}_{unix_ts}.dmp", kind.file_tag());
    base_dir.join(file_name)
}

fn default_dump_directory() -> PathBuf {
    if let Some(user_profile) = std::env::var_os("USERPROFILE") {
        let desktop = PathBuf::from(user_profile).join("Desktop");
        if desktop.is_dir() {
            return desktop.join("rustmgr-dumps");
        }
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local_app_data).join("rustmgr").join("dumps");
    }
    std::env::temp_dir().join("rustmgr-dumps")
}

/// Captures a Windows minidump (or full memory dump) of `pid` to `output_path`.
///
/// Rejects kernel pseudo-PIDs (`0`, `4`) and in-process self-dumping (`std::process::id()`).
/// On any failure, removes any partially written `.dmp` file before returning `Err`.
pub fn write_process_minidump(pid: u32, output_path: &Path, kind: DumpKind) -> Result<DumpResult> {
    if pid == 0 || pid == 4 {
        return Err(SysError::AccessDenied {
            context: format!("write_process_minidump(pid={pid})"),
        });
    }
    if pid == std::process::id() {
        return Err(SysError::InvalidInput(
            "cannot dump rustmgr itself in-process".to_string(),
        ));
    }
    if output_path.as_os_str().is_empty() {
        return Err(SysError::InvalidInput(
            "dump output path must not be empty".to_string(),
        ));
    }

    let proc_handle = open_process_for_minidump(pid)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let wide_path = to_wide_null(output_path);
    // SAFETY: `wide_path` is NUL-terminated UTF-16; creates or overwrites destination `.dmp` file.
    let raw_file = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            null(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    let Some(file_handle) = OwnedHandle::new(raw_file) else {
        return Err(SysError::last_win32(format!(
            "CreateFileW({})",
            output_path.display()
        )));
    };

    let write_outcome: Result<u64> = (|| {
        let _dbghelp_guard = DBGHELP_LOCK.lock();
        let dbghelp = OwnedLibrary::load_system_dbghelp()?;
        let write_dump = dbghelp.resolve_minidump_write_dump()?;

        // SAFETY: `proc_handle` has query/VM-read rights, `file_handle` is a writable file handle,
        // and all optional parameter pointers are null. Serialized by `DBGHELP_LOCK`.
        let ok = unsafe {
            write_dump(
                proc_handle.raw(),
                pid,
                file_handle.raw(),
                kind.minidump_flags(),
                null(),
                null(),
                null(),
            )
        };
        if ok == 0 {
            // SAFETY: Reads last error set by `MiniDumpWriteDump` (often an HRESULT).
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED || code == HRESULT_E_ACCESSDENIED {
                return Err(SysError::AccessDenied {
                    context: format!("MiniDumpWriteDump(pid={pid})"),
                });
            }
            return Err(SysError::from_win32(
                code,
                format!("MiniDumpWriteDump(pid={pid})"),
            ));
        }

        let mut file_size = 0i64;
        // SAFETY: `file_handle` is a valid open file handle; `file_size` is valid output storage.
        let size_ok = unsafe { GetFileSizeEx(file_handle.raw(), &mut file_size) };
        if size_ok == 0 {
            return Err(SysError::last_win32("GetFileSizeEx(minidump)"));
        }
        let bytes_written = u64::try_from(file_size).unwrap_or(0);
        if bytes_written == 0 {
            return Err(SysError::Win32 {
                code: 0,
                context: format!("MiniDumpWriteDump(pid={pid}) wrote 0 bytes"),
            });
        }
        Ok(bytes_written)
    })();

    // Close the Win32 file handle BEFORE returning or deleting any partial dump file.
    drop(file_handle);

    match write_outcome {
        Ok(bytes_written) => Ok(DumpResult {
            path: output_path.to_path_buf(),
            bytes_written,
            kind,
        }),
        Err(err) => {
            let _ = std::fs::remove_file(output_path);
            Err(err)
        }
    }
}

fn open_process_for_minidump(pid: u32) -> Result<OwnedHandle> {
    // SAFETY: Standard Win32 `OpenProcess` with rights required for handle + memory dump streams.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE,
            0,
            pid,
        )
    };
    if let Some(handle) = OwnedHandle::new(raw) {
        return Ok(handle);
    }

    // SAFETY: Reads thread-local error from immediately preceding `OpenProcess`.
    let first_err = unsafe { GetLastError() };
    if first_err == ERROR_ACCESS_DENIED {
        // Fallback without `PROCESS_DUP_HANDLE` when target ACL forbids handle duplication.
        // SAFETY: Narrower `OpenProcess` request for memory + thread minidump streams.
        let fallback = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if let Some(handle) = OwnedHandle::new(fallback) {
            return Ok(handle);
        }
    }

    if first_err == ERROR_INVALID_PARAMETER {
        return Err(SysError::NotFound {
            context: format!("OpenProcess(pid={pid}) for minidump"),
        });
    }
    Err(SysError::from_win32(
        first_err,
        format!("OpenProcess(pid={pid}) for minidump"),
    ))
}

fn system32_dir() -> Option<PathBuf> {
    let mut buf = vec![0u16; 260];
    // SAFETY: `buf` is valid writable UTF-16 storage of length `buf.len()`.
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    let len_usize = len as usize;
    if len_usize >= buf.len() {
        buf.resize(len_usize + 1, 0);
        // SAFETY: Resized `buf` matches required length returned above.
        let len2 = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len2 == 0 || (len2 as usize) >= buf.len() {
            return None;
        }
        return Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len2 as usize],
        )));
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len_usize])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[test]
    fn sanitizes_process_names_and_builds_default_dump_paths() {
        assert_eq!(sanitize_dump_name("notepad.exe"), "notepad.exe");
        assert_eq!(sanitize_dump_name("my_app-2.0.exe"), "my_app-2.0.exe");
        assert_eq!(sanitize_dump_name(r"..\..\evil\app?.exe"), "evil_app_.exe");
        assert_eq!(sanitize_dump_name("   ...///   "), "process");
        assert_eq!(sanitize_dump_name(""), "process");
        assert_eq!(sanitize_dump_name("Привет Мир!.exe"), "exe");
        assert!(!sanitize_dump_name("a..b..c").contains(".."));

        let mini = default_dump_path("test app?.exe", 4242, DumpKind::Mini);
        let mini_name = mini.file_name().unwrap().to_string_lossy();
        assert!(
            mini_name.starts_with("test_app_.exe_pid4242_mini_"),
            "unexpected mini dump filename: {mini_name}"
        );
        assert!(mini_name.ends_with(".dmp"));

        let full = default_dump_path("game.exe", 99, DumpKind::Full);
        let full_name = full.file_name().unwrap().to_string_lossy();
        assert!(
            full_name.starts_with("game.exe_pid99_full_"),
            "unexpected full dump filename: {full_name}"
        );
        assert!(full_name.ends_with(".dmp"));
    }

    #[test]
    fn verifies_minidump_flag_constants() {
        assert_eq!(
            DumpKind::Mini.minidump_flags(),
            0x0000_0004 | 0x0000_0020 | 0x0000_1000
        );
        assert_eq!(
            DumpKind::Full.minidump_flags(),
            0x0000_0002 | 0x0000_0004 | 0x0000_0020 | 0x0000_0800 | 0x0000_1000
        );
    }

    #[test]
    fn rejects_system_and_self_pids_without_creating_files() {
        let tmp = std::env::temp_dir().join(format!(
            "rustmgr_minidump_reject_{}.dmp",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        assert!(
            write_process_minidump(0, &tmp, DumpKind::Mini)
                .unwrap_err()
                .is_access_denied()
        );
        assert!(
            write_process_minidump(4, &tmp, DumpKind::Mini)
                .unwrap_err()
                .is_access_denied()
        );

        let self_err = write_process_minidump(std::process::id(), &tmp, DumpKind::Mini)
            .expect_err("self-dump must be rejected");
        assert!(
            matches!(self_err, SysError::InvalidInput(_)),
            "expected InvalidInput for self-dump, got {self_err:?}"
        );
        assert!(
            !tmp.exists(),
            "rejected minidump calls must not create output files"
        );
    }

    #[test]
    fn live_writes_valid_mdmp_minidump_for_child_process() {
        struct ChildCleanup {
            child: Child,
            dump_path: PathBuf,
        }
        impl Drop for ChildCleanup {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                let _ = std::fs::remove_file(&self.dump_path);
            }
        }

        let child = Command::new("cmd.exe")
            .args(["/c", "ping", "-n", "6", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn short-lived cmd.exe child for minidump test");
        let child_pid = child.id();
        let dump_path = std::env::temp_dir().join(format!(
            "rustmgr_live_minidump_test_{}_{}.dmp",
            std::process::id(),
            child_pid
        ));
        let _ = std::fs::remove_file(&dump_path);
        let guard = ChildCleanup {
            child,
            dump_path: dump_path.clone(),
        };

        // Give `cmd.exe` a brief moment to initialize before dumping.
        std::thread::sleep(Duration::from_millis(150));

        let result = write_process_minidump(child_pid, &dump_path, DumpKind::Mini)
            .expect("write_process_minidump must succeed on owned child process");
        assert_eq!(result.path, dump_path);
        assert_eq!(result.kind, DumpKind::Mini);
        assert!(
            result.bytes_written > 4,
            "minidump must contain header + streams, got {} bytes",
            result.bytes_written
        );

        let mut magic = [0u8; 4];
        let mut f = std::fs::File::open(&dump_path).expect("open written .dmp file");
        f.read_exact(&mut magic).expect("read MDMP magic header");
        assert_eq!(
            &magic, b"MDMP",
            "minidump file must start with b\"MDMP\" signature"
        );

        drop(f);
        drop(guard);
        assert!(
            !dump_path.exists(),
            "temp minidump file must be cleaned up after test"
        );
    }
}
