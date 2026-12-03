//! Windows Startup apps enumeration and real Enable/Disable control via
//! Registry (`Run` / `StartupApproved\Run`) and Startup shell folders.

use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY,
    REG_BINARY, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegSetValueExW,
};

use crate::error::{Result, SysError};
use crate::process::actions::parse_shell_command_exe;
use crate::process::metadata::query_version_info;
use crate::win32::handle::OwnedRegKey;
use crate::win32::strings::{from_wide_null, to_wide_null};

/// Location where a startup entry is registered in Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StartupSource {
    RegistryCurrentUser,
    RegistryLocalMachine,
    RegistryLocalMachine32,
    FolderCurrentUser,
    FolderAllUsers,
}

impl StartupSource {
    /// Returns the `(root_hkey, approved_subkey)` pair used by Windows Task Manager to enable/disable entries.
    fn approval_registry_target(self) -> (HKEY, &'static str) {
        match self {
            Self::RegistryCurrentUser => (
                HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            ),
            Self::RegistryLocalMachine => (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            ),
            Self::RegistryLocalMachine32 => (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32",
            ),
            Self::FolderCurrentUser => (
                HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder",
            ),
            Self::FolderAllUsers => (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder",
            ),
        }
    }
}

/// Real Windows startup item matching the Startup apps tab in Windows Task Manager.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupEntry {
    /// Registry value name or startup folder file name (unique within `source`).
    pub name: String,
    /// Raw command line or shortcut path.
    pub command: String,
    /// Resolved executable path when extractable and present on disk.
    pub exe_path: Option<PathBuf>,
    /// Publisher (`CompanyName` from PE version info when available).
    pub publisher: String,
    /// Whether Windows currently allows this entry to launch at sign-in.
    pub enabled: bool,
    pub source: StartupSource,
}

/// Enumerates all Registry `Run` entries (HKCU, HKLM, HKLM WOW6432Node) and Startup folders,
/// resolving real Enabled/Disabled status from Windows `StartupApproved` keys.
#[must_use]
pub fn enumerate_startup_entries() -> Vec<StartupEntry> {
    let mut entries = Vec::new();

    collect_registry_run(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ,
        StartupSource::RegistryCurrentUser,
        &mut entries,
    );
    collect_registry_run(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ,
        StartupSource::RegistryLocalMachine,
        &mut entries,
    );
    collect_registry_run(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ | KEY_WOW64_32KEY,
        StartupSource::RegistryLocalMachine32,
        &mut entries,
    );

    if let Some(appdata) = std::env::var_os("APPDATA") {
        let dir = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        collect_startup_folder(&dir, StartupSource::FolderCurrentUser, &mut entries);
    }
    if let Some(progdata) = std::env::var_os("ProgramData") {
        let dir = PathBuf::from(progdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        collect_startup_folder(&dir, StartupSource::FolderAllUsers, &mut entries);
    }

    entries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    entries
}

/// Enables or disables a startup entry by writing the standard 12-byte Windows `StartupApproved`
/// binary state flag (`0x02` = Enabled, `0x03` = Disabled) matching native Task Manager.
pub fn set_startup_enabled(entry: &StartupEntry, enabled: bool) -> Result<()> {
    let (root, subkey) = entry.source.approval_registry_target();
    let wide_subkey = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Creates or opens the standard Windows `StartupApproved` key.
    let rc = unsafe {
        RegCreateKeyExW(
            root,
            wide_subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut raw_key,
            null_mut(),
        )
    };
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            subkey,
            "RegCreateKeyExW(StartupApproved)",
        ));
    }
    let key = OwnedRegKey::new(raw_key)
        .ok_or_else(|| SysError::from_registry(rc, subkey, "RegCreateKeyExW returned null"))?;

    // Windows Task Manager binary format: byte 0 = 0x02 (enabled) or 0x03 (disabled),
    // bytes 1..4 = 0, bytes 4..12 = FILETIME when disabled (or 0 when enabled).
    let mut data = [0u8; 12];
    data[0] = if enabled { 0x02 } else { 0x03 };

    let wide_name = to_wide_null(&entry.name);
    // SAFETY: `key` is a valid owned HKEY with `KEY_SET_VALUE`; `data` is 12 bytes.
    let rc = unsafe {
        RegSetValueExW(
            key.raw(),
            wide_name.as_ptr(),
            0,
            REG_BINARY,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    if rc != 0 {
        return Err(SysError::from_registry(
            rc,
            subkey,
            format!("RegSetValueExW('{}')", entry.name),
        ));
    }
    Ok(())
}

fn collect_registry_run(
    root: HKEY,
    subkey: &str,
    access: u32,
    source: StartupSource,
    out: &mut Vec<StartupEntry>,
) {
    let approvals = read_approval_map(source);
    let wide_subkey = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Read-only registry key open.
    if unsafe { RegOpenKeyExW(root, wide_subkey.as_ptr(), 0, access, &mut raw_key) } != 0 {
        return;
    }
    let Some(key) = OwnedRegKey::new(raw_key) else {
        return;
    };

    let mut index = 0u32;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 2048];

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut val_type = 0u32;

        // SAFETY: Buffers have exact lengths passed via `name_len` and `data_len`.
        let rc = unsafe {
            RegEnumValueW(
                key.raw(),
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut val_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        index = index.saturating_add(1);

        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != 0 || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
            continue;
        }

        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())])
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }

        let u16_count = ((data_len as usize) / 2).min(data_buf.len() / 2);
        let wide_val: Vec<u16> = data_buf[..u16_count * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        let command = from_wide_null(&wide_val).trim().to_string();
        let exe_path = parse_shell_command_exe(&command).filter(|p| p.exists());
        let publisher = exe_path
            .as_deref()
            .and_then(|p| query_version_info(p).company_name)
            .unwrap_or_default();
        let enabled = approvals
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(true);

        out.push(StartupEntry {
            name,
            command,
            exe_path,
            publisher,
            enabled,
            source,
        });
    }
}

fn collect_startup_folder(dir: &PathBuf, source: StartupSource, out: &mut Vec<StartupEntry>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let approvals = read_approval_map(source);
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let enabled = approvals
            .get(&file_name.to_ascii_lowercase())
            .copied()
            .unwrap_or(true);
        let publisher = if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            query_version_info(&path).company_name.unwrap_or_default()
        } else {
            String::new()
        };

        out.push(StartupEntry {
            name: file_name.to_string(),
            command: path.display().to_string(),
            exe_path: Some(path),
            publisher,
            enabled,
            source,
        });
    }
}

/// Reads Windows `StartupApproved` binary values; even low nibble (`0x02`, `0x06`) means Enabled,
/// odd (`0x03`, `0x07`, etc.) means Disabled.
fn read_approval_map(source: StartupSource) -> FxHashMap<String, bool> {
    let mut map = FxHashMap::default();
    let (root, subkey) = source.approval_registry_target();
    let wide_subkey = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Standard read-only registry open.
    if unsafe { RegOpenKeyExW(root, wide_subkey.as_ptr(), 0, KEY_READ, &mut raw_key) } != 0 {
        return map;
    }
    let Some(key) = OwnedRegKey::new(raw_key) else {
        return map;
    };

    let mut index = 0u32;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 64];

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut val_type = 0u32;

        // SAFETY: Buffers match lengths passed to `RegEnumValueW`.
        let rc = unsafe {
            RegEnumValueW(
                key.raw(),
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut val_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        index = index.saturating_add(1);
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != 0 || val_type != REG_BINARY || data_len == 0 {
            continue;
        }

        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())])
            .trim()
            .to_ascii_lowercase();
        let enabled = is_approval_byte_enabled(data_buf[0]);
        map.insert(name, enabled);
    }
    map
}

#[inline]
pub(crate) const fn is_approval_byte_enabled(first_byte: u8) -> bool {
    (first_byte & 0x01) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interprets_windows_startup_approved_flags_correctly() {
        assert!(is_approval_byte_enabled(0x02));
        assert!(is_approval_byte_enabled(0x06));
        assert!(!is_approval_byte_enabled(0x03));
        assert!(!is_approval_byte_enabled(0x07));
    }

    #[test]
    fn enumerates_live_startup_entries_without_panicking() {
        let entries = enumerate_startup_entries();
        for e in &entries {
            assert!(!e.name.is_empty());
        }
    }
}
