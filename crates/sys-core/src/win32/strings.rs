//! UTF-16 conversion and NT device path -> DOS path translation utilities.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{GetLogicalDriveStringsW, QueryDosDeviceW};

use crate::win32::ntapi::UnicodeString;

/// Encodes an `&str` / `&OsStr` as a null-terminated UTF-16 vector.
#[must_use]
pub fn to_wide_null(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Converts a null-terminated UTF-16 slice (stopping at the first NUL) to a `String`.
#[must_use]
pub fn from_wide_null(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

/// Converts a raw NUL-terminated `PWSTR`/`PCWSTR` pointer into a `String`.
///
/// # Safety
/// `ptr` must be either null or point to a valid NUL-terminated UTF-16 string.
#[must_use]
pub unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: Caller guarantees `ptr` is NUL-terminated within valid readable memory.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
        if len > 65_536 {
            break;
        }
    }
    // SAFETY: `len` u16 elements are readable starting at `ptr`.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

/// Safely decodes a kernel [`UnicodeString`] into a `String`.
///
/// # Safety
/// `us.buffer` must be null or valid for `us.length / 2` `u16` reads.
#[must_use]
pub unsafe fn from_unicode_string(us: &UnicodeString) -> String {
    if us.buffer.is_null() || us.length == 0 {
        return String::new();
    }
    let count = (us.length / 2) as usize;
    // SAFETY: Caller guarantees `us.buffer` is valid for `count` UTF-16 code units.
    let slice = unsafe { std::slice::from_raw_parts(us.buffer, count) };
    String::from_utf16_lossy(slice)
}

/// Mapping from NT device paths (e.g. `\Device\HarddiskVolume3`) to DOS drive roots (`C:`).
#[derive(Debug, Clone, Default)]
pub struct DosDeviceMapper {
    /// Pairs of `(nt_device_prefix_lowercase, dos_drive)` sorted longest-prefix first.
    mappings: Vec<(String, String)>,
}

impl DosDeviceMapper {
    /// Queries current Windows logical drives and builds an NT-to-DOS prefix table.
    #[must_use]
    pub fn capture() -> Self {
        let mut mappings = Vec::new();
        let mut drives_buf = vec![0u16; 512];
        // SAFETY: `drives_buf` is valid writable memory of length `drives_buf.len()`.
        let len =
            unsafe { GetLogicalDriveStringsW(drives_buf.len() as u32, drives_buf.as_mut_ptr()) };
        if len == 0 || len as usize > drives_buf.len() {
            return Self { mappings };
        }

        let mut start = 0usize;
        let used = len as usize;
        while start < used {
            let end = drives_buf[start..used]
                .iter()
                .position(|&c| c == 0)
                .map(|o| start + o)
                .unwrap_or(used);
            if end == start {
                break;
            }
            let drive = String::from_utf16_lossy(&drives_buf[start..end]);
            let drive_no_slash = drive.trim_end_matches('\\');
            if !drive_no_slash.is_empty() {
                let wide_drive = to_wide_null(drive_no_slash);
                let mut target = vec![0u16; 512];
                // SAFETY: `wide_drive` is NUL-terminated and `target` has capacity 512 u16s.
                let chars = unsafe {
                    QueryDosDeviceW(
                        wide_drive.as_ptr(),
                        target.as_mut_ptr(),
                        target.len() as u32,
                    )
                };
                if chars > 0 {
                    let nt_prefix = from_wide_null(&target[..(chars as usize).min(target.len())]);
                    if !nt_prefix.is_empty() {
                        mappings.push((nt_prefix.to_ascii_lowercase(), drive_no_slash.to_string()));
                    }
                }
            }
            start = end + 1;
        }

        // Longest NT prefix first so `\Device\HarddiskVolume10` matches before `\Device\HarddiskVolume1`.
        mappings.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        Self { mappings }
    }

    /// Converts an NT path like `\Device\HarddiskVolume3\Windows\System32\notepad.exe`
    /// into `C:\Windows\System32\notepad.exe` if a matching drive mapping exists.
    #[must_use]
    pub fn nt_to_dos(&self, nt_path: &str) -> String {
        let lower = nt_path.to_ascii_lowercase();
        for (prefix, dos) in &self.mappings {
            if lower.starts_with(prefix) {
                let rest = &nt_path[prefix.len()..];
                if rest.is_empty() || rest.starts_with('\\') {
                    return format!("{dos}{rest}");
                }
            }
        }
        // Handle `\??\UNC\server\share` -> `\\server\share` before generic `\??\` prefix.
        if lower.starts_with(r"\??\unc\") {
            return format!(r"\\{}", &nt_path[r"\??\unc\".len()..]);
        }
        // Handle `\??\C:\...` Win32-in-NT prefix
        if let Some(stripped) = nt_path.strip_prefix(r"\??\") {
            return stripped.to_string();
        }
        // Handle `\Device\Mup\server\share` -> `\\server\share`
        if lower.starts_with(r"\device\mup\") {
            return format!(r"\\{}", &nt_path[r"\device\mup\".len()..]);
        }
        // Handle `\Device\NamedPipe\name` -> `\\.\pipe\name`
        if lower.starts_with(r"\device\namedpipe\") {
            return format!(r"\\.\pipe\{}", &nt_path[r"\device\namedpipe\".len()..]);
        }
        nt_path.to_string()
    }

    /// Converts a Win32 DOS path (e.g. `C:\foo\bar.txt`) into canonicalized lowercase NT path
    /// if the drive letter maps to an NT device.
    #[must_use]
    pub fn dos_to_nt(&self, dos_path: &str) -> Option<String> {
        let cleaned = dos_path.strip_prefix(r"\\?\").unwrap_or(dos_path);
        let lower = cleaned.to_ascii_lowercase();
        for (nt_prefix, dos) in &self.mappings {
            let dos_lower = dos.to_ascii_lowercase();
            if lower.starts_with(&dos_lower) {
                let rest = &cleaned[dos.len()..];
                if rest.is_empty() || rest.starts_with('\\') {
                    return Some(format!("{nt_prefix}{rest}"));
                }
            }
        }
        None
    }

    /// Returns the number of discovered drive mappings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mappings.len()
    }

    /// Returns `true` if no drive mappings were discovered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }
}

/// Normalizes a filesystem path by stripping any `\\?\` verbatim prefix.
#[must_use]
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_roundtrip_and_nul_truncation() {
        let w = to_wide_null("rustmgr-тест");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide_null(&w), "rustmgr-тест");
        let with_embedded_nul = [b'a' as u16, b'b' as u16, 0, b'c' as u16];
        assert_eq!(from_wide_null(&with_embedded_nul), "ab");
    }

    #[test]
    fn dos_device_mapper_translates_system_drive() {
        let mapper = DosDeviceMapper::capture();
        assert!(
            !mapper.is_empty(),
            "Windows should expose at least one logical drive"
        );
        let nt = mapper.dos_to_nt(r"C:\Windows\System32\cmd.exe");
        if let Some(nt_path) = nt {
            let roundtrip = mapper.nt_to_dos(&nt_path);
            assert!(
                roundtrip.eq_ignore_ascii_case(r"C:\Windows\System32\cmd.exe"),
                "expected C:\\Windows\\System32\\cmd.exe, got {roundtrip}"
            );
        }
    }

    #[test]
    fn nt_to_dos_handles_longest_prefix_first() {
        let mapper = DosDeviceMapper {
            mappings: vec![
                (r"\device\harddiskvolume10".to_string(), "D:".to_string()),
                (r"\device\harddiskvolume1".to_string(), "C:".to_string()),
            ],
        };
        assert_eq!(
            mapper.nt_to_dos(r"\Device\HarddiskVolume10\data\file.bin"),
            r"D:\data\file.bin"
        );
        assert_eq!(
            mapper.nt_to_dos(r"\Device\HarddiskVolume1\Windows\notepad.exe"),
            r"C:\Windows\notepad.exe"
        );
        assert_eq!(mapper.nt_to_dos(r"\??\E:\test.txt"), r"E:\test.txt");
        assert_eq!(
            mapper.nt_to_dos(r"\??\UNC\fileserver\share\doc.txt"),
            r"\\fileserver\share\doc.txt"
        );
        assert_eq!(
            mapper.nt_to_dos(r"\Device\Mup\fileserver\share\doc.txt"),
            r"\\fileserver\share\doc.txt"
        );
        assert_eq!(
            mapper.nt_to_dos(r"\Device\NamedPipe\rustmgr-pipe"),
            r"\\.\pipe\rustmgr-pipe"
        );
    }
}
