//! System physical RAM, commit charge, cached standby/modified memory, and kernel pools.

use std::ffi::c_void;
use std::mem::size_of;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::error::{Result, SysError};
use crate::win32::ntapi::{
    SYSTEM_MEMORY_LIST_INFORMATION_CLASS, SystemMemoryListInformation, nt_success, ntapi,
};

/// System memory metrics matching Windows Task Manager's Memory tab.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryTelemetry {
    pub total_physical_bytes: u64,
    pub in_use_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: f32,
    pub commit_used_bytes: u64,
    pub commit_limit_bytes: u64,
    pub cached_bytes: u64,
    pub paged_pool_bytes: u64,
    pub non_paged_pool_bytes: u64,
    pub page_size_bytes: u64,
}

/// Collects current physical, commit, cached, and kernel pool memory statistics.
pub fn collect_memory_telemetry() -> Result<MemoryTelemetry> {
    let mut mem_ex: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem_ex.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `mem_ex.dwLength` is initialized to the struct size.
    if unsafe { GlobalMemoryStatusEx(&mut mem_ex) } == 0 {
        return Err(SysError::last_win32("GlobalMemoryStatusEx"));
    }

    let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: `pi.cb` is initialized to the struct size.
    if unsafe { K32GetPerformanceInfo(&mut pi, pi.cb) } == 0 {
        return Err(SysError::last_win32("K32GetPerformanceInfo"));
    }

    let page_size = pi.PageSize as u64;
    let total_physical = mem_ex.ullTotalPhys;
    let available = mem_ex.ullAvailPhys;
    let in_use = total_physical.saturating_sub(available);
    let usage_percent = if total_physical > 0 {
        ((in_use as f64 / total_physical as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    let commit_used = (pi.CommitTotal as u64).saturating_mul(page_size);
    let commit_limit = (pi.CommitLimit as u64).saturating_mul(page_size);
    let paged_pool = (pi.KernelPaged as u64).saturating_mul(page_size);
    let non_paged_pool = (pi.KernelNonpaged as u64).saturating_mul(page_size);

    // Prefer accurate Standby + Modified page list count when `SeProfileSingleProcessPrivilege`
    // is available; otherwise fall back cleanly to `SystemCache * PageSize`.
    let cached_bytes = query_standby_and_modified_bytes(page_size)
        .unwrap_or_else(|| (pi.SystemCache as u64).saturating_mul(page_size));

    Ok(MemoryTelemetry {
        total_physical_bytes: total_physical,
        in_use_bytes: in_use,
        available_bytes: available,
        usage_percent,
        commit_used_bytes: commit_used,
        commit_limit_bytes: commit_limit,
        cached_bytes,
        paged_pool_bytes: paged_pool,
        non_paged_pool_bytes: non_paged_pool,
        page_size_bytes: page_size,
    })
}

fn query_standby_and_modified_bytes(page_size: u64) -> Option<u64> {
    let api = ntapi().ok()?;
    let mut info = SystemMemoryListInformation::default();
    let mut ret_len = 0u32;
    // SAFETY: `info` matches `SystemMemoryListInformation` layout and size.
    let status = unsafe {
        (api.NtQuerySystemInformation)(
            SYSTEM_MEMORY_LIST_INFORMATION_CLASS,
            (&mut info as *mut SystemMemoryListInformation).cast::<c_void>(),
            size_of::<SystemMemoryListInformation>() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) {
        return None;
    }
    let standby_pages: u64 = info.page_count_by_priority.iter().map(|&p| p as u64).sum();
    let modified_pages =
        (info.modified_page_count as u64).saturating_add(info.modified_no_write_page_count as u64);
    Some(
        standby_pages
            .saturating_add(modified_pages)
            .saturating_mul(page_size),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_valid_memory_telemetry() {
        let mem = collect_memory_telemetry().expect("memory telemetry must succeed");
        assert!(mem.total_physical_bytes > 512 * 1024 * 1024);
        assert!(mem.in_use_bytes > 0);
        assert!(mem.in_use_bytes <= mem.total_physical_bytes);
        assert!((0.0..=100.0).contains(&mem.usage_percent));
        assert!(mem.commit_limit_bytes >= mem.total_physical_bytes / 2);
        assert!(mem.page_size_bytes >= 4096);
    }
}
