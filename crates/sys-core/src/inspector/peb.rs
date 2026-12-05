//! Process Environment Block (PEB) reader for 64-bit native and 32-bit WoW64 processes.
//!
//! Reads `RTL_USER_PROCESS_PARAMETERS` via `NtQueryInformationProcess` + `ReadProcessMemory`
//! to extract the full command line, current working directory (`cwd`), image path, and
//! process environment block without injecting code into the target process.

use std::ffi::c_void;
use std::mem::size_of;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQueryEx,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    PROCESS_BASIC_INFORMATION_CLASS, PROCESS_WOW64_INFORMATION_CLASS, ProcessBasicInformation,
    UnicodeString, UnicodeString32, nt_success, ntapi,
};

/// `RTL_USER_PROC_PARAMS_NORMALIZED` flag bit inside `RTL_USER_PROCESS_PARAMETERS::Flags`.
const RTL_USER_PROC_PARAMS_NORMALIZED: u32 = 0x0000_0001;

// Verified Windows x64 PEB & RTL_USER_PROCESS_PARAMETERS field offsets.
const PEB64_PROCESS_PARAMETERS_OFFSET: usize = 0x20;
const PARAMS64_FLAGS_OFFSET: usize = 0x08;
const PARAMS64_CURRENT_DIR_OFFSET: usize = 0x38;
const PARAMS64_IMAGE_PATH_OFFSET: usize = 0x60;
const PARAMS64_COMMAND_LINE_OFFSET: usize = 0x70;
const PARAMS64_ENVIRONMENT_OFFSET: usize = 0x80;
const PARAMS64_HEADER_SIZE: usize = 0x88;

// Verified Windows 32-bit (WoW64) PEB32 & RTL_USER_PROCESS_PARAMETERS32 field offsets.
const PEB32_PROCESS_PARAMETERS_OFFSET: usize = 0x10;
const PARAMS32_FLAGS_OFFSET: usize = 0x08;
const PARAMS32_CURRENT_DIR_OFFSET: usize = 0x24;
const PARAMS32_IMAGE_PATH_OFFSET: usize = 0x38;
const PARAMS32_COMMAND_LINE_OFFSET: usize = 0x40;
const PARAMS32_ENVIRONMENT_OFFSET: usize = 0x48;
const PARAMS32_HEADER_SIZE: usize = 0x4C;

/// Hard upper bound on any single PEB string read (64 KiB) to guard against corrupt remote memory.
const MAX_PEB_STRING_BYTES: usize = 64 * 1024;
/// Hard upper bound on a process environment block read (512 KiB).
const MAX_ENV_BLOCK_BYTES: usize = 512 * 1024;
/// Chunk size used when incrementally scanning the remote environment block.
const ENV_CHUNK_BYTES: usize = 4096;

/// Process Environment Block details extracted from a live process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PebInfo {
    /// `true` if the target process is a 32-bit WoW64 process running on 64-bit Windows.
    pub is_wow64: bool,
    /// Full command line string passed to the process.
    pub command_line: Option<String>,
    /// Current working directory (`CURDIR.DosPath`), if available.
    pub current_directory: Option<String>,
    /// Image path stored in `RTL_USER_PROCESS_PARAMETERS::ImagePathName`.
    pub image_path: Option<String>,
    /// Environment variables sorted case-insensitively by variable name.
    pub environment: Vec<(String, String)>,
}

/// Reads the PEB of `pid` (supporting both 64-bit native and 32-bit WoW64 targets).
///
/// Returns [`SysError::AccessDenied`] on kernel/PPL/elevated processes when the caller lacks
/// `PROCESS_QUERY_INFORMATION | PROCESS_VM_READ`.
pub fn inspect_peb(pid: u32) -> Result<PebInfo> {
    if pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("kernel PID {pid} has no user-mode PEB"),
        });
    }

    // SAFETY: Standard read-only Win32 `OpenProcess` request.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    let handle = OwnedHandle::new(raw).ok_or_else(|| {
        SysError::last_win32(format!("OpenProcess(QUERY_INFO|VM_READ, pid={pid})"))
    })?;

    let api = ntapi()?;

    // Detect 32-bit WoW64 processes first; `ProcessWow64Information` returns the 32-bit PEB address.
    let mut wow64_peb: usize = 0;
    let mut ret_len = 0u32;
    // SAFETY: `wow64_peb` has exact size `size_of::<usize>()` expected by `ProcessWow64Information`.
    let wow64_status = unsafe {
        (api.NtQueryInformationProcess)(
            handle.raw(),
            PROCESS_WOW64_INFORMATION_CLASS,
            (&mut wow64_peb as *mut usize).cast::<c_void>(),
            size_of::<usize>() as u32,
            &mut ret_len,
        )
    };

    if nt_success(wow64_status) && wow64_peb != 0 {
        match read_peb32(&handle, wow64_peb) {
            Ok(info) => return Ok(info),
            Err(_) => {
                // Fallback to 64-bit PEB (still flagging `is_wow64 = true`).
                let mut info = read_peb64(&handle)?;
                info.is_wow64 = true;
                return Ok(info);
            }
        }
    }

    read_peb64(&handle)
}

fn read_peb64(handle: &OwnedHandle) -> Result<PebInfo> {
    let api = ntapi()?;
    let mut pbi = ProcessBasicInformation::default();
    let mut ret_len = 0u32;
    // SAFETY: `pbi` matches Windows x64 `PROCESS_BASIC_INFORMATION` ABI (48 bytes).
    let status = unsafe {
        (api.NtQueryInformationProcess)(
            handle.raw(),
            PROCESS_BASIC_INFORMATION_CLASS,
            (&mut pbi as *mut ProcessBasicInformation).cast::<c_void>(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(
            status,
            "NtQueryInformationProcess(ProcessBasicInformation)",
        ));
    }
    if pbi.peb_base_address == 0 {
        return Err(SysError::NotFound {
            context: "process PEB base address is null".to_string(),
        });
    }

    let mut params_ptr_bytes = [0u8; size_of::<usize>()];
    read_remote_exact(
        handle,
        pbi.peb_base_address + PEB64_PROCESS_PARAMETERS_OFFSET,
        &mut params_ptr_bytes,
    )?;
    let params_addr = usize::from_ne_bytes(params_ptr_bytes);
    if params_addr == 0 {
        return Err(SysError::NotFound {
            context: "PEB ProcessParameters pointer is null".to_string(),
        });
    }

    let mut header = [0u8; PARAMS64_HEADER_SIZE];
    read_remote_exact(handle, params_addr, &mut header)?;

    let flags = u32::from_ne_bytes(
        header[PARAMS64_FLAGS_OFFSET..PARAMS64_FLAGS_OFFSET + 4]
            .try_into()
            .expect("4 bytes"),
    );
    // SAFETY: Fixed slice offsets match verified x64 `RTL_USER_PROCESS_PARAMETERS` layout.
    let cwd_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS64_CURRENT_DIR_OFFSET)
                .cast::<UnicodeString>(),
        )
    };
    let img_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS64_IMAGE_PATH_OFFSET)
                .cast::<UnicodeString>(),
        )
    };
    let cmd_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS64_COMMAND_LINE_OFFSET)
                .cast::<UnicodeString>(),
        )
    };
    let env_addr = usize::from_ne_bytes(
        header[PARAMS64_ENVIRONMENT_OFFSET..PARAMS64_ENVIRONMENT_OFFSET + size_of::<usize>()]
            .try_into()
            .expect("usize bytes"),
    );

    let current_directory = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        cwd_us.buffer as usize,
        cwd_us.length,
    );
    let image_path = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        img_us.buffer as usize,
        img_us.length,
    );
    let command_line = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        cmd_us.buffer as usize,
        cmd_us.length,
    );
    let environment = read_remote_environment(handle, env_addr);

    Ok(PebInfo {
        is_wow64: false,
        command_line,
        current_directory,
        image_path,
        environment,
    })
}

fn read_peb32(handle: &OwnedHandle, peb32_addr: usize) -> Result<PebInfo> {
    let mut params_ptr_bytes = [0u8; 4];
    read_remote_exact(
        handle,
        peb32_addr + PEB32_PROCESS_PARAMETERS_OFFSET,
        &mut params_ptr_bytes,
    )?;
    let params_addr = u32::from_ne_bytes(params_ptr_bytes) as usize;
    if params_addr == 0 {
        return Err(SysError::NotFound {
            context: "PEB32 ProcessParameters pointer is null".to_string(),
        });
    }

    let mut header = [0u8; PARAMS32_HEADER_SIZE];
    read_remote_exact(handle, params_addr, &mut header)?;

    let flags = u32::from_ne_bytes(
        header[PARAMS32_FLAGS_OFFSET..PARAMS32_FLAGS_OFFSET + 4]
            .try_into()
            .expect("4 bytes"),
    );
    // SAFETY: Fixed slice offsets match verified x86 `RTL_USER_PROCESS_PARAMETERS32` layout.
    let cwd_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS32_CURRENT_DIR_OFFSET)
                .cast::<UnicodeString32>(),
        )
    };
    let img_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS32_IMAGE_PATH_OFFSET)
                .cast::<UnicodeString32>(),
        )
    };
    let cmd_us = unsafe {
        std::ptr::read_unaligned(
            header
                .as_ptr()
                .add(PARAMS32_COMMAND_LINE_OFFSET)
                .cast::<UnicodeString32>(),
        )
    };
    let env_addr = u32::from_ne_bytes(
        header[PARAMS32_ENVIRONMENT_OFFSET..PARAMS32_ENVIRONMENT_OFFSET + 4]
            .try_into()
            .expect("4 bytes"),
    ) as usize;

    let current_directory = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        cwd_us.buffer as usize,
        cwd_us.length,
    );
    let image_path = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        img_us.buffer as usize,
        img_us.length,
    );
    let command_line = read_remote_unicode_string(
        handle,
        params_addr,
        flags,
        cmd_us.buffer as usize,
        cmd_us.length,
    );
    let environment = read_remote_environment(handle, env_addr);

    Ok(PebInfo {
        is_wow64: true,
        command_line,
        current_directory,
        image_path,
        environment,
    })
}

fn read_remote_exact(handle: &OwnedHandle, address: usize, dst: &mut [u8]) -> Result<()> {
    if address == 0 || dst.is_empty() {
        return Err(SysError::InvalidInput(
            "invalid remote address or empty buffer".to_string(),
        ));
    }
    let mut bytes_read = 0usize;
    // SAFETY: `handle` has `PROCESS_VM_READ`; `dst` is valid writable memory of `dst.len()` bytes.
    let ok = unsafe {
        ReadProcessMemory(
            handle.raw(),
            address as *const c_void,
            dst.as_mut_ptr().cast::<c_void>(),
            dst.len(),
            &mut bytes_read,
        )
    };
    if ok == 0 || bytes_read != dst.len() {
        return Err(SysError::last_win32(format!(
            "ReadProcessMemory(addr=0x{address:X}, len={})",
            dst.len()
        )));
    }
    Ok(())
}

fn read_remote_unicode_string(
    handle: &OwnedHandle,
    params_addr: usize,
    flags: u32,
    raw_buffer: usize,
    length_bytes: u16,
) -> Option<String> {
    if raw_buffer == 0 || length_bytes == 0 {
        return None;
    }
    let addr = if (flags & RTL_USER_PROC_PARAMS_NORMALIZED) == 0 && raw_buffer < 0x10_0000 {
        params_addr.saturating_add(raw_buffer)
    } else {
        raw_buffer
    };
    let byte_len = (usize::from(length_bytes) & !1).min(MAX_PEB_STRING_BYTES);
    if byte_len == 0 {
        return None;
    }
    let mut raw = vec![0u8; byte_len];
    read_remote_exact(handle, addr, &mut raw).ok()?;

    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let trimmed_end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let decoded = String::from_utf16_lossy(&wide[..trimmed_end]);
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn read_remote_environment(handle: &OwnedHandle, env_addr: usize) -> Vec<(String, String)> {
    if env_addr == 0 {
        return Vec::new();
    }

    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `VirtualQueryEx` reads memory region metadata into valid `mbi` storage.
    let queried = unsafe {
        VirtualQueryEx(
            handle.raw(),
            env_addr as *const c_void,
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried == 0 || mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0
    {
        return Vec::new();
    }

    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    let max_bytes = region_end.saturating_sub(env_addr).min(MAX_ENV_BLOCK_BYTES) & !1;
    if max_bytes < 2 {
        return Vec::new();
    }

    let mut all_wide = Vec::with_capacity(max_bytes.min(16 * 1024) / 2);
    let mut offset = 0usize;
    let mut prev_was_nul = false;

    while offset < max_bytes {
        let to_read = (max_bytes - offset).min(ENV_CHUNK_BYTES) & !1;
        if to_read == 0 {
            break;
        }
        let mut chunk = vec![0u8; to_read];
        let mut bytes_read = 0usize;
        // SAFETY: `chunk` is valid writable memory of `to_read` bytes.
        let ok = unsafe {
            ReadProcessMemory(
                handle.raw(),
                (env_addr + offset) as *const c_void,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut bytes_read,
            )
        };
        if ok == 0 || bytes_read < 2 {
            break;
        }
        let valid_bytes = bytes_read & !1;
        let mut hit_end = false;
        for &pair in chunk[..valid_bytes].as_chunks::<2>().0 {
            let unit = u16::from_le_bytes(pair);
            if unit == 0 {
                if all_wide.is_empty() || prev_was_nul {
                    hit_end = true;
                    break;
                }
                prev_was_nul = true;
                all_wide.push(0);
            } else {
                prev_was_nul = false;
                all_wide.push(unit);
            }
        }
        if hit_end {
            break;
        }
        offset += valid_bytes;
    }

    parse_environment_block(&all_wide)
}

/// Parses a UTF-16 NUL-separated Windows environment block into sorted `(KEY, VALUE)` pairs.
///
/// Correctly handles Windows hidden per-drive variables whose names begin with `'='`
/// (e.g. `=C:=C:\Windows`).
#[must_use]
pub fn parse_environment_block(wide: &[u16]) -> Vec<(String, String)> {
    let mut vars = Vec::new();
    for slice in wide.split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let entry = String::from_utf16_lossy(slice);
        let search_from = usize::from(entry.starts_with('='));
        if let Some(rel_eq) = entry[search_from..].find('=') {
            let eq = search_from + rel_eq;
            let key = entry[..eq].to_string();
            let val = entry[eq + 1..].to_string();
            if !key.is_empty() {
                vars.push((key, val));
            }
        }
    }
    vars.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    vars
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn parses_environment_block_including_drive_vars_and_unicode() {
        let raw = "=C:=C:\\Users\\test\0PATH=C:\\Windows;C:\\Tools\0LANG=Русский=UTF8\0EMPTY=\0\0";
        let wide: Vec<u16> = raw.encode_utf16().collect();
        let vars = parse_environment_block(&wide);
        assert_eq!(vars.len(), 4);
        assert!(vars.contains(&("=C:".to_string(), r"C:\Users\test".to_string())));
        assert!(vars.contains(&("PATH".to_string(), r"C:\Windows;C:\Tools".to_string())));
        assert!(vars.contains(&("LANG".to_string(), "Русский=UTF8".to_string())));
        assert!(vars.contains(&("EMPTY".to_string(), String::new())));
    }

    #[test]
    fn inspects_own_process_peb_accurately() {
        let peb = inspect_peb(std::process::id()).expect("must read own PEB");
        assert!(!peb.is_wow64);
        assert!(
            peb.command_line.as_deref().is_some_and(|c| !c.is_empty()),
            "own command line should be present"
        );
        let actual_cwd = std::env::current_dir().expect("current_dir");
        let peb_cwd = peb.current_directory.expect("own cwd must be present");
        let norm_actual = actual_cwd
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let norm_peb = peb_cwd.trim_end_matches('\\').to_ascii_lowercase();
        assert_eq!(norm_peb, norm_actual);
        assert!(
            peb.environment
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("PATH")),
            "own environment must contain PATH"
        );
    }

    #[test]
    fn rejects_kernel_pids_gracefully() {
        assert!(inspect_peb(0).unwrap_err().is_access_denied());
        assert!(inspect_peb(4).unwrap_err().is_access_denied());
    }

    #[test]
    fn inspects_wow64_32bit_child_peb_when_syswow64_available() {
        use std::process::Stdio;
        let syswow_cmd = Path::new(r"C:\Windows\SysWOW64\cmd.exe");
        if !syswow_cmd.exists() {
            return;
        }
        let mut child = Command::new(syswow_cmd)
            .args(["/C", "ping -n 15 127.0.0.1 >NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("RUSTMGR_WOW64_SENTINEL", "phase3_ok")
            .spawn()
            .expect("spawn SysWOW64 cmd.exe");
        let child_pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(120));

        let peb = inspect_peb(child_pid);
        let _ = crate::process::kill_process_tree(child_pid);
        let _ = child.kill();
        let _ = child.wait();
        let peb = peb.expect("must read WoW64 PEB");

        assert!(peb.is_wow64, "SysWOW64 cmd.exe must be detected as WoW64");
        assert!(
            peb.command_line
                .as_deref()
                .unwrap_or_default()
                .contains("127.0.0.1"),
            "WoW64 command line missing expected arg: {:?}",
            peb.command_line
        );
        assert!(
            peb.environment
                .iter()
                .any(|(k, v)| k == "RUSTMGR_WOW64_SENTINEL" && v == "phase3_ok"),
            "WoW64 environment missing custom sentinel variable"
        );
    }
}
