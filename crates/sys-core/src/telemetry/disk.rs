//! Physical disk performance counters (locale-independent `PdhAddEnglishCounterW`)
//! and logical volume capacity enumeration.

use std::ptr::{null, null_mut};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tracing::debug;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};

use crate::win32::strings::{from_wide_ptr, to_wide_null};

/// Per-physical-disk I/O telemetry sample.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhysicalDiskTelemetry {
    /// Instance label reported by Windows (e.g. `"0 C:"`, `"1 D:"`).
    pub name: String,
    /// Active time percentage (`0.0..=100.0`).
    pub active_percent: f32,
    pub read_bytes_per_sec: u64,
    pub write_bytes_per_sec: u64,
    /// Average transfer response time in milliseconds.
    pub avg_response_ms: f32,
    pub queue_length: f32,
}

/// Logical drive capacity & type summary (e.g. `C:\`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogicalVolumeInfo {
    pub root_path: String,
    pub drive_type: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Aggregate + per-disk + per-volume disk telemetry snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskTelemetry {
    pub total_active_percent: f32,
    pub total_read_bytes_per_sec: u64,
    pub total_write_bytes_per_sec: u64,
    pub disks: Vec<PhysicalDiskTelemetry>,
    pub volumes: Vec<LogicalVolumeInfo>,
}

/// Stateful PDH disk performance collector using locale-independent English counter names.
pub struct DiskCollector {
    query: PDH_HQUERY,
    active_counter: PDH_HCOUNTER,
    read_counter: PDH_HCOUNTER,
    write_counter: PDH_HCOUNTER,
    latency_counter: PDH_HCOUNTER,
    queue_counter: PDH_HCOUNTER,
    primed: bool,
}

// SAFETY: `PDH_HQUERY` and `PDH_HCOUNTER` are opaque handles accessed exclusively from the
// single owner (`&mut self`) on the poller thread.
unsafe impl Send for DiskCollector {}

impl DiskCollector {
    /// Initializes a PDH query with English `\PhysicalDisk(*)\...` counters.
    ///
    /// Gracefully degrades to a no-op PDH handle if Windows performance counters are disabled.
    #[must_use]
    pub fn new() -> Self {
        let mut query: PDH_HQUERY = null_mut();
        // SAFETY: Standard PDH query open.
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != ERROR_SUCCESS {
            debug!("PdhOpenQueryW failed for DiskCollector; continuing with volume-only data");
            return Self::empty();
        }

        let active_counter = add_english_counter(query, r"\PhysicalDisk(*)\% Disk Time");
        let read_counter = add_english_counter(query, r"\PhysicalDisk(*)\Disk Read Bytes/sec");
        let write_counter = add_english_counter(query, r"\PhysicalDisk(*)\Disk Write Bytes/sec");
        let latency_counter =
            add_english_counter(query, r"\PhysicalDisk(*)\Avg. Disk sec/Transfer");
        let queue_counter =
            add_english_counter(query, r"\PhysicalDisk(*)\Current Disk Queue Length");

        // Prime rate counters so the next poll already has a baseline sample.
        // SAFETY: `query` is an open PDH query handle.
        let primed = unsafe { PdhCollectQueryData(query) } == ERROR_SUCCESS;

        Self {
            query,
            active_counter,
            read_counter,
            write_counter,
            latency_counter,
            queue_counter,
            primed,
        }
    }

    fn empty() -> Self {
        Self {
            query: null_mut(),
            active_counter: null_mut(),
            read_counter: null_mut(),
            write_counter: null_mut(),
            latency_counter: null_mut(),
            queue_counter: null_mut(),
            primed: false,
        }
    }

    /// Collects live physical disk throughput/activity and logical volume capacities.
    #[must_use]
    pub fn collect(&mut self) -> DiskTelemetry {
        let volumes = collect_logical_volumes();
        let mut out = DiskTelemetry {
            volumes,
            ..DiskTelemetry::default()
        };

        if self.query.is_null() {
            return out;
        }

        // SAFETY: `self.query` is a valid open PDH query handle.
        if unsafe { PdhCollectQueryData(self.query) } != ERROR_SUCCESS {
            return out;
        }
        if !self.primed {
            self.primed = true;
            return out;
        }

        let active_map = read_pdh_array(self.active_counter);
        let read_map = read_pdh_array(self.read_counter);
        let write_map = read_pdh_array(self.write_counter);
        let latency_map = read_pdh_array(self.latency_counter);
        let queue_map = read_pdh_array(self.queue_counter);

        let mut names: Vec<String> = active_map
            .keys()
            .chain(read_map.keys())
            .chain(write_map.keys())
            .cloned()
            .collect();
        names.sort();
        names.dedup();

        for name in names {
            let active = active_map
                .get(&name)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 100.0) as f32;
            let read_bps = read_map.get(&name).copied().unwrap_or(0.0).max(0.0) as u64;
            let write_bps = write_map.get(&name).copied().unwrap_or(0.0).max(0.0) as u64;
            let latency_ms =
                (latency_map.get(&name).copied().unwrap_or(0.0).max(0.0) * 1000.0) as f32;
            let queue = queue_map.get(&name).copied().unwrap_or(0.0).max(0.0) as f32;

            if name == "_Total" {
                out.total_active_percent = active;
                out.total_read_bytes_per_sec = read_bps;
                out.total_write_bytes_per_sec = write_bps;
            } else {
                out.disks.push(PhysicalDiskTelemetry {
                    name,
                    active_percent: active,
                    read_bytes_per_sec: read_bps,
                    write_bytes_per_sec: write_bps,
                    avg_response_ms: latency_ms,
                    queue_length: queue,
                });
            }
        }

        out
    }
}

impl Default for DiskCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DiskCollector {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // SAFETY: Closes owned PDH query handle once.
            unsafe {
                PdhCloseQuery(self.query);
            }
            self.query = null_mut();
        }
    }
}

pub(crate) fn add_english_counter(query: PDH_HQUERY, path: &str) -> PDH_HCOUNTER {
    let wide = to_wide_null(path);
    let mut counter: PDH_HCOUNTER = null_mut();
    // SAFETY: `query` is open; `wide` is NUL-terminated English counter path.
    let status = unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) };
    if status == ERROR_SUCCESS {
        counter
    } else {
        debug!(
            path,
            status = format_args!("0x{status:08X}"),
            "PdhAddEnglishCounterW failed"
        );
        null_mut()
    }
}

pub(crate) fn read_pdh_array(counter: PDH_HCOUNTER) -> FxHashMap<String, f64> {
    let mut result = FxHashMap::default();
    if counter.is_null() {
        return result;
    }

    let mut buf_size = 0u32;
    let mut item_count = 0u32;
    // SAFETY: Initial sizing call with null output buffer.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut buf_size,
            &mut item_count,
            null_mut(),
        )
    };
    if status != PDH_MORE_DATA || buf_size == 0 || item_count == 0 {
        return result;
    }

    let mut raw = vec![0u8; buf_size as usize];
    // SAFETY: `raw` has exact size `buf_size`.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut buf_size,
            &mut item_count,
            raw.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
        )
    };
    if status != ERROR_SUCCESS {
        return result;
    }

    let items_ptr = raw.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    for i in 0..(item_count as usize) {
        // SAFETY: `item_count` entries were populated by PDH inside `raw`.
        let item = unsafe { &*items_ptr.add(i) };
        if item.FmtValue.CStatus == ERROR_SUCCESS {
            // SAFETY: `szName` points to a NUL-terminated UTF-16 string inside `raw`.
            let name = unsafe { from_wide_ptr(item.szName) };
            // SAFETY: Requested `PDH_FMT_DOUBLE`, so `doubleValue` union variant is active.
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            if value.is_finite() {
                result.insert(name, value);
            }
        }
    }
    result
}

/// Enumerates mounted logical volumes (`C:\`, etc.) and their capacity / free space.
#[must_use]
pub fn collect_logical_volumes() -> Vec<LogicalVolumeInfo> {
    let mut buf = vec![0u16; 512];
    // SAFETY: `buf` is valid writable UTF-16 storage.
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
    if len == 0 || len as usize > buf.len() {
        return Vec::new();
    }

    let mut volumes = Vec::new();
    let mut start = 0usize;
    let used = len as usize;
    while start < used {
        let end = buf[start..used]
            .iter()
            .position(|&c| c == 0)
            .map(|o| start + o)
            .unwrap_or(used);
        if end == start {
            break;
        }
        let root = String::from_utf16_lossy(&buf[start..end]);
        let wide_root = to_wide_null(&root);
        // SAFETY: `wide_root` is NUL-terminated.
        let dtype_code = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
        let drive_type = match dtype_code {
            2 => "Removable",
            3 => "Fixed",
            4 => "Network",
            5 => "CD-ROM",
            6 => "RAM Disk",
            _ => "Unknown",
        }
        .to_string();

        // Skip querying free space on optical/unknown drives to avoid spinning up empty trays.
        let (total_bytes, free_bytes) = if matches!(dtype_code, 2 | 3 | 6) {
            let mut free_avail = 0u64;
            let mut total = 0u64;
            let mut total_free = 0u64;
            // SAFETY: Output pointers are valid writable u64s.
            if unsafe {
                GetDiskFreeSpaceExW(
                    wide_root.as_ptr(),
                    &mut free_avail,
                    &mut total,
                    &mut total_free,
                )
            } != 0
            {
                (total, total_free)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };

        volumes.push(LogicalVolumeInfo {
            root_path: root,
            drive_type,
            total_bytes,
            free_bytes,
        });
        start = end + 1;
    }

    volumes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn collects_volumes_and_english_pdh_physical_disks() {
        let mut collector = DiskCollector::new();
        thread::sleep(Duration::from_millis(60));
        let snap = collector.collect();
        assert!(
            !snap.volumes.is_empty(),
            "must detect at least one logical volume"
        );
        let fixed = snap.volumes.iter().find(|v| v.total_bytes > 0);
        assert!(
            fixed.is_some(),
            "expected at least one fixed volume with positive capacity"
        );
        assert!((0.0..=100.0).contains(&snap.total_active_percent));
    }
}
