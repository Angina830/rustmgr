//! Virtual memory map inspection (`VirtualQueryEx` + cached `GetMappedFileNameW`).
//!
//! Walks a target process's virtual address space to surface committed and reserved
//! regions, page protections, mapped image/file backing paths, and security anomalies
//! such as committed `RWX` pages or executable regions unbacked by a file on disk.

use std::ffi::c_void;
use std::mem::size_of;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, GetLastError, HANDLE,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, MEM_RESERVE,
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_NOCACHE, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOMBINE, PAGE_WRITECOPY, VirtualQueryEx,
};
use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::DosDeviceMapper;

/// Hard upper bound on non-free virtual memory regions collected in one inspection pass.
pub const MAX_MEMORY_REGIONS: usize = 16_384;

/// State of a virtual memory region (`MEMORY_BASIC_INFORMATION::State`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemoryRegionState {
    Commit,
    Reserve,
    Free,
}

/// Backing type of a virtual memory region (`MEMORY_BASIC_INFORMATION::Type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemoryRegionType {
    Image,
    Mapped,
    Private,
    Unknown,
}

/// Metadata describing a single contiguous virtual memory region in a target process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRegionInfo {
    /// Base virtual address of this region.
    pub base_address: u64,
    /// Base virtual address of the initial allocation (`VirtualAlloc` / `MapViewOfFile` / DLL base).
    pub allocation_base: u64,
    /// Size of this contiguous region in bytes.
    pub size: u64,
    /// Commit / reserve / free state.
    pub state: MemoryRegionState,
    /// Image / mapped / private backing type.
    pub region_type: MemoryRegionType,
    /// Raw Win32 `PAGE_*` protection bitmask.
    pub protect: u32,
    /// Human-readable protection label (e.g. `RWX`, `RX`, `RW+G`, `NOACCESS`).
    pub protect_label: String,
    /// `true` if committed with `PAGE_EXECUTE_READWRITE` or `PAGE_EXECUTE_WRITECOPY`
    /// (excluding guard / no-access pages).
    pub is_rwx: bool,
    /// `true` if committed with execute permissions and not backed by an image/file on disk.
    pub is_unbacked_exec: bool,
    /// Resolved DOS path of the backing image or memory-mapped file, if any.
    pub mapped_file: Option<String>,
}

/// Summary and full region listing returned by [`inspect_memory_map`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryMapResult {
    pub pid: u32,
    pub regions: Vec<MemoryRegionInfo>,
    pub total_committed_bytes: u64,
    pub total_private_bytes: u64,
    pub total_image_bytes: u64,
    pub total_mapped_bytes: u64,
    pub rwx_count: usize,
    pub unbacked_exec_count: usize,
    pub truncated: bool,
}

/// Formats a Win32 `PAGE_*` protection bitmask into a compact human-readable label
/// (e.g. `RWX`, `RX`, `RW`, `R`, `WC`, `NOACCESS`, plus `+G` for `PAGE_GUARD`,
/// `+NC` for `PAGE_NOCACHE`, `+WC` for `PAGE_WRITECOMBINE`).
#[must_use]
pub fn format_page_protection(protect: u32) -> String {
    if protect == 0 {
        return "---".to_string();
    }

    let base = protect & 0xFF;
    let base_str = match base {
        0 => "---",
        PAGE_NOACCESS => "NOACCESS",
        PAGE_READONLY => "R",
        PAGE_READWRITE => "RW",
        PAGE_WRITECOPY => "WC",
        PAGE_EXECUTE => "X",
        PAGE_EXECUTE_READ => "RX",
        PAGE_EXECUTE_READWRITE => "RWX",
        PAGE_EXECUTE_WRITECOPY => "WCX",
        _ => "",
    };

    let mut label = if base_str.is_empty() {
        format!("0x{base:02X}")
    } else {
        base_str.to_string()
    };

    if (protect & PAGE_GUARD) != 0 {
        label.push_str("+G");
    }
    if (protect & PAGE_NOCACHE) != 0 {
        label.push_str("+NC");
    }
    if (protect & PAGE_WRITECOMBINE) != 0 {
        label.push_str("+WC");
    }
    label
}

/// Returns `true` if a region is committed and writable+executable (`PAGE_EXECUTE_READWRITE`
/// or `PAGE_EXECUTE_WRITECOPY`), ignoring `PAGE_GUARD` and `PAGE_NOACCESS` regions.
#[must_use]
pub const fn is_rwx_protection(state: MemoryRegionState, protect: u32) -> bool {
    if !matches!(state, MemoryRegionState::Commit) {
        return false;
    }
    if (protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = protect & 0xFF;
    base == PAGE_EXECUTE_READWRITE || base == PAGE_EXECUTE_WRITECOPY
}

/// Returns `true` if a committed region has any execute permission (`PAGE_EXECUTE*`)
/// and is either `Private` or unbacked by a file (`mapped_file.is_none() && region_type != Image`).
#[must_use]
pub fn is_unbacked_exec_region(
    state: MemoryRegionState,
    region_type: MemoryRegionType,
    protect: u32,
    mapped_file: Option<&str>,
) -> bool {
    if !matches!(state, MemoryRegionState::Commit) {
        return false;
    }
    if (protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = protect & 0xFF;
    let is_exec = matches!(
        base,
        PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
    );
    if !is_exec {
        return false;
    }
    region_type == MemoryRegionType::Private
        || (mapped_file.is_none() && region_type != MemoryRegionType::Image)
}

/// Inspects the virtual address space of `pid` using `VirtualQueryEx` and resolves
/// backing paths for `MEM_IMAGE` and `MEM_MAPPED` regions via `GetMappedFileNameW`.
///
/// `MEM_FREE` gaps are skipped by default; totals summarize all visited `MEM_COMMIT` regions.
pub fn inspect_memory_map(pid: u32) -> Result<MemoryMapResult> {
    if pid == 0 || pid == 4 {
        return Err(SysError::AccessDenied {
            context: format!("inspect_memory_map(pid={pid})"),
        });
    }

    let handle = open_process_for_memory_map(pid)?;
    let dos_mapper = DosDeviceMapper::capture();

    let mut result = MemoryMapResult {
        pid,
        regions: Vec::with_capacity(256),
        ..MemoryMapResult::default()
    };
    let mut mapped_file_cache: FxHashMap<u64, Option<String>> = FxHashMap::default();
    let mut name_buf = vec![0u16; 512];
    let mut addr: usize = 0;

    loop {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `handle` has `PROCESS_QUERY_INFORMATION`; `mbi` is valid writable storage.
        let queried = unsafe {
            VirtualQueryEx(
                handle.raw(),
                addr as *const c_void,
                &mut mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.RegionSize == 0 {
            break;
        }

        let base_usize = mbi.BaseAddress as usize;
        let region_size = mbi.RegionSize;
        let state = decode_region_state(mbi.State);

        if state != MemoryRegionState::Free {
            if result.regions.len() >= MAX_MEMORY_REGIONS {
                result.truncated = true;
                break;
            }

            let base_address = base_usize as u64;
            let allocation_base = mbi.AllocationBase as usize as u64;
            let size = region_size as u64;
            let region_type = decode_region_type(mbi.Type);
            let protect = mbi.Protect;

            let mapped_file = if matches!(
                region_type,
                MemoryRegionType::Image | MemoryRegionType::Mapped
            ) {
                resolve_mapped_file_cached(
                    handle.raw(),
                    base_usize,
                    allocation_base,
                    &dos_mapper,
                    &mut mapped_file_cache,
                    &mut name_buf,
                )
            } else {
                None
            };

            let is_rwx = is_rwx_protection(state, protect);
            let is_unbacked_exec =
                is_unbacked_exec_region(state, region_type, protect, mapped_file.as_deref());

            if state == MemoryRegionState::Commit {
                result.total_committed_bytes = result.total_committed_bytes.saturating_add(size);
                match region_type {
                    MemoryRegionType::Private => {
                        result.total_private_bytes =
                            result.total_private_bytes.saturating_add(size);
                    }
                    MemoryRegionType::Image => {
                        result.total_image_bytes = result.total_image_bytes.saturating_add(size);
                    }
                    MemoryRegionType::Mapped => {
                        result.total_mapped_bytes = result.total_mapped_bytes.saturating_add(size);
                    }
                    MemoryRegionType::Unknown => {}
                }
                if is_rwx {
                    result.rwx_count += 1;
                }
                if is_unbacked_exec {
                    result.unbacked_exec_count += 1;
                }
            }

            result.regions.push(MemoryRegionInfo {
                base_address,
                allocation_base,
                size,
                state,
                region_type,
                protect,
                protect_label: format_page_protection(protect),
                is_rwx,
                is_unbacked_exec,
                mapped_file,
            });
        }

        let Some(next_addr) = base_usize.checked_add(region_size) else {
            break;
        };
        if next_addr <= addr {
            break;
        }
        addr = next_addr;
    }

    Ok(result)
}

fn open_process_for_memory_map(pid: u32) -> Result<OwnedHandle> {
    // SAFETY: Standard read-only `OpenProcess` request for address-space inspection.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if let Some(handle) = OwnedHandle::new(raw) {
        return Ok(handle);
    }

    // SAFETY: Reads thread-local Win32 error set by the immediately preceding `OpenProcess`.
    let first_err = unsafe { GetLastError() };
    if first_err == ERROR_ACCESS_DENIED {
        // Fallback when `PROCESS_VM_READ` is denied; `VirtualQueryEx` only requires query rights.
        // SAFETY: Narrower read-only `OpenProcess` request.
        let fallback_raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
        if let Some(handle) = OwnedHandle::new(fallback_raw) {
            return Ok(handle);
        }
    }

    if first_err == ERROR_INVALID_PARAMETER {
        return Err(SysError::NotFound {
            context: format!("OpenProcess(pid={pid}) for memory map"),
        });
    }
    Err(SysError::from_win32(
        first_err,
        format!("OpenProcess(pid={pid}) for memory map"),
    ))
}

const fn decode_region_state(raw: u32) -> MemoryRegionState {
    match raw {
        MEM_COMMIT => MemoryRegionState::Commit,
        MEM_RESERVE => MemoryRegionState::Reserve,
        MEM_FREE => MemoryRegionState::Free,
        _ => MemoryRegionState::Free,
    }
}

const fn decode_region_type(raw: u32) -> MemoryRegionType {
    match raw {
        MEM_IMAGE => MemoryRegionType::Image,
        MEM_MAPPED => MemoryRegionType::Mapped,
        MEM_PRIVATE => MemoryRegionType::Private,
        _ => MemoryRegionType::Unknown,
    }
}

fn resolve_mapped_file_cached(
    proc_handle: HANDLE,
    base_address: usize,
    allocation_base: u64,
    dos_mapper: &DosDeviceMapper,
    cache: &mut FxHashMap<u64, Option<String>>,
    scratch: &mut Vec<u16>,
) -> Option<String> {
    if allocation_base != 0
        && let Some(cached) = cache.get(&allocation_base)
    {
        return cached.clone();
    }

    let resolved = query_mapped_file_name(proc_handle, base_address, dos_mapper, scratch);
    if allocation_base != 0 {
        cache.insert(allocation_base, resolved.clone());
    }
    resolved
}

fn query_mapped_file_name(
    proc_handle: HANDLE,
    address: usize,
    dos_mapper: &DosDeviceMapper,
    buf: &mut Vec<u16>,
) -> Option<String> {
    if buf.len() < 512 {
        buf.resize(512, 0);
    }

    for _ in 0..3 {
        // SAFETY: `proc_handle` is a valid open process handle and `buf` has capacity `buf.len()`.
        let len = unsafe {
            K32GetMappedFileNameW(
                proc_handle,
                address as *const c_void,
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if len == 0 {
            return None;
        }
        let len_usize = len as usize;
        // `K32GetMappedFileNameW` returns `buf.len()` (or `buf.len() - 1` depending on Windows build)
        // when the NT path was truncated; grow and retry once if near capacity.
        if len_usize + 1 >= buf.len() && buf.len() < 8_192 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        let nt_path = String::from_utf16_lossy(&buf[..len_usize.min(buf.len())]);
        let trimmed = nt_path.trim_end_matches('\0');
        if trimmed.is_empty() {
            return None;
        }
        return Some(dos_mapper.nt_to_dos(trimmed));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_all_standard_page_protections_and_modifiers() {
        assert_eq!(format_page_protection(0), "---");
        assert_eq!(format_page_protection(PAGE_NOACCESS), "NOACCESS");
        assert_eq!(format_page_protection(PAGE_READONLY), "R");
        assert_eq!(format_page_protection(PAGE_READWRITE), "RW");
        assert_eq!(format_page_protection(PAGE_WRITECOPY), "WC");
        assert_eq!(format_page_protection(PAGE_EXECUTE), "X");
        assert_eq!(format_page_protection(PAGE_EXECUTE_READ), "RX");
        assert_eq!(format_page_protection(PAGE_EXECUTE_READWRITE), "RWX");
        assert_eq!(format_page_protection(PAGE_EXECUTE_WRITECOPY), "WCX");

        assert_eq!(format_page_protection(PAGE_READWRITE | PAGE_GUARD), "RW+G");
        assert_eq!(
            format_page_protection(PAGE_EXECUTE_READWRITE | PAGE_NOCACHE),
            "RWX+NC"
        );
        assert_eq!(
            format_page_protection(PAGE_READONLY | PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE),
            "R+G+NC+WC"
        );
    }

    #[test]
    fn classifies_rwx_and_unbacked_exec_accurately() {
        // Committed RWX / WCX -> true
        assert!(is_rwx_protection(
            MemoryRegionState::Commit,
            PAGE_EXECUTE_READWRITE
        ));
        assert!(is_rwx_protection(
            MemoryRegionState::Commit,
            PAGE_EXECUTE_WRITECOPY
        ));
        assert!(is_rwx_protection(
            MemoryRegionState::Commit,
            PAGE_EXECUTE_READWRITE | PAGE_NOCACHE
        ));

        // Guarded, no-access, non-writable exec, or reserved -> false
        assert!(!is_rwx_protection(
            MemoryRegionState::Commit,
            PAGE_EXECUTE_READWRITE | PAGE_GUARD
        ));
        assert!(!is_rwx_protection(
            MemoryRegionState::Commit,
            PAGE_EXECUTE_READ
        ));
        assert!(!is_rwx_protection(MemoryRegionState::Commit, PAGE_NOACCESS));
        assert!(!is_rwx_protection(
            MemoryRegionState::Reserve,
            PAGE_EXECUTE_READWRITE
        ));

        // Private executable commit -> unbacked exec
        assert!(is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Private,
            PAGE_EXECUTE_READ,
            None
        ));
        assert!(is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Private,
            PAGE_EXECUTE_READWRITE,
            Some(r"C:\should_not_hide_private.bin")
        ));

        // Anonymous mapped executable (no backing file) -> unbacked exec
        assert!(is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Mapped,
            PAGE_EXECUTE_READ,
            None
        ));

        // File-backed mapped executable or Image -> backed (NOT unbacked)
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Mapped,
            PAGE_EXECUTE_READ,
            Some(r"C:\Windows\System32\foo.dat")
        ));
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Image,
            PAGE_EXECUTE_READ,
            Some(r"C:\Windows\System32\ntdll.dll")
        ));
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Image,
            PAGE_EXECUTE_READ,
            None
        ));

        // Non-executable private or guarded/reserved -> false
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Private,
            PAGE_READWRITE,
            None
        ));
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Commit,
            MemoryRegionType::Private,
            PAGE_EXECUTE_READ | PAGE_GUARD,
            None
        ));
        assert!(!is_unbacked_exec_region(
            MemoryRegionState::Reserve,
            MemoryRegionType::Private,
            PAGE_EXECUTE_READWRITE,
            None
        ));
    }

    #[test]
    fn rejects_system_and_nonexistent_pids() {
        assert!(inspect_memory_map(0).unwrap_err().is_access_denied());
        assert!(inspect_memory_map(4).unwrap_err().is_access_denied());
        assert!(inspect_memory_map(0x7FFF_FFFC).is_err());
    }

    #[test]
    fn live_inspect_memory_map_on_current_process() {
        let pid = std::process::id();
        let map = inspect_memory_map(pid).expect("inspect_memory_map must succeed on own PID");

        assert_eq!(map.pid, pid);
        assert!(
            !map.regions.is_empty(),
            "own process must have non-empty virtual memory regions"
        );
        assert!(
            map.total_committed_bytes > 0,
            "committed total must be positive"
        );
        assert!(
            map.total_private_bytes > 0,
            "private committed total must be positive"
        );
        assert!(
            map.total_image_bytes > 0,
            "image committed total must be positive"
        );
        assert!(
            map.regions
                .iter()
                .all(|r| r.state != MemoryRegionState::Free),
            "MEM_FREE regions must be skipped by default"
        );

        let own_exe = std::env::current_exe().expect("current_exe");
        let own_file_name = own_exe
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        let has_resolved_image = map.regions.iter().any(|r| {
            r.region_type == MemoryRegionType::Image
                && r.mapped_file
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(&own_file_name))
        });
        assert!(
            has_resolved_image,
            "expected resolved image path containing '{own_file_name}' in own memory map"
        );

        // Verify DOS translation converted `\Device\HarddiskVolume...` into a drive letter path.
        let has_dos_image = map.regions.iter().any(|r| {
            r.region_type == MemoryRegionType::Image
                && r.mapped_file
                    .as_deref()
                    .is_some_and(|p| p.as_bytes().get(1) == Some(&b':'))
        });
        assert!(
            has_dos_image,
            "mapped image paths should be translated to DOS drive paths"
        );
    }
}
