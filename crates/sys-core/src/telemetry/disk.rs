//! Physical disk performance counters (locale-independent `PdhAddEnglishCounterW`)
//! and logical volume capacity enumeration.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tracing::debug;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDriveStringsW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegOpenKeyExW, RegQueryValueExW,
};

use crate::win32::handle::{OwnedHandle, OwnedRegKey};
use crate::win32::strings::{from_wide_null, to_wide_null};

/// `IOCTL_STORAGE_QUERY_PROPERTY` control code (`CTL_CODE(IOCTL_STORAGE_BASE, 0x0500, METHOD_BUFFERED, FILE_ANY_ACCESS)`).
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
/// `StorageDeviceSeekPenaltyProperty` = 7.
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
/// `PropertyStandardQuery` = 0.
const PROPERTY_STANDARD_QUERY: u32 = 0;

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 1],
}

#[repr(C)]
struct DeviceSeekPenaltyDescriptor {
    version: u32,
    size: u32,
    incurs_seek_penalty: u8,
}

/// Per-physical-disk I/O telemetry sample.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhysicalDiskTelemetry {
    /// Instance label reported by Windows (e.g. `"0 C:"`, `"1 D:"`).
    pub name: String,
    /// Hardware model string (e.g. `"KINGSTON SNV3S1000G"`), queried once at startup.
    #[serde(default)]
    pub model: String,
    /// Media classification (`"SSD"`, `"NVMe"`, `"HDD"`, or `""`).
    #[serde(default)]
    pub media_type: String,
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

/// Refresh logical volume free-space queries every N ticks (free space changes slowly).
const VOLUME_REFRESH_STRIDE: u32 = 5;

/// Owned PDH query handle closed automatically on drop.
pub(crate) struct OwnedPdhQuery(PDH_HQUERY);

// SAFETY: Opaque PDH query handle has no thread affinity once transferred exclusively
// to the single owning collector thread that performs `PdhCollectQueryData`.
unsafe impl Send for OwnedPdhQuery {}

impl OwnedPdhQuery {
    pub(crate) fn open() -> Option<Self> {
        let mut query: PDH_HQUERY = null_mut();
        // SAFETY: Standard PDH query open.
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } == ERROR_SUCCESS && !query.is_null() {
            Some(Self(query))
        } else {
            None
        }
    }

    pub(crate) fn raw(&self) -> PDH_HQUERY {
        self.0
    }
}

impl Drop for OwnedPdhQuery {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Closes owned PDH query handle once.
            unsafe {
                PdhCloseQuery(self.0);
            }
            self.0 = null_mut();
        }
    }
}

/// Primed PDH query and physical disk counters.
pub(crate) struct DiskPdhQuery {
    query: OwnedPdhQuery,
    active_counter: PDH_HCOUNTER,
    read_counter: PDH_HCOUNTER,
    write_counter: PDH_HCOUNTER,
    latency_counter: PDH_HCOUNTER,
    queue_counter: PDH_HCOUNTER,
    primed: bool,
}

// SAFETY: `PDH_HCOUNTER` handles belong exclusively to `query` (`OwnedPdhQuery: Send`).
unsafe impl Send for DiskPdhQuery {}

/// Background-initialized static disk metadata and PDH counters attached asynchronously.
pub(crate) struct DiskDeferredData {
    static_info: FxHashMap<u32, (String, String)>,
    pdh: Option<DiskPdhQuery>,
}

/// Opens and primes English `\PhysicalDisk(*)` PDH counters.
fn init_disk_pdh() -> Option<DiskPdhQuery> {
    let Some(query) = OwnedPdhQuery::open() else {
        debug!("PdhOpenQueryW failed for DiskCollector; continuing with volume-only data");
        return None;
    };

    let raw = query.raw();
    let active_counter = add_english_counter(raw, r"\PhysicalDisk(*)\% Disk Time");
    let read_counter = add_english_counter(raw, r"\PhysicalDisk(*)\Disk Read Bytes/sec");
    let write_counter = add_english_counter(raw, r"\PhysicalDisk(*)\Disk Write Bytes/sec");
    let latency_counter = add_english_counter(raw, r"\PhysicalDisk(*)\Avg. Disk sec/Transfer");
    let queue_counter = add_english_counter(raw, r"\PhysicalDisk(*)\Current Disk Queue Length");

    // Prime rate counters so the next poll already has a baseline sample.
    // SAFETY: `raw` is an open PDH query handle.
    let primed = unsafe { PdhCollectQueryData(raw) } == ERROR_SUCCESS;

    Some(DiskPdhQuery {
        query,
        active_counter,
        read_counter,
        write_counter,
        latency_counter,
        queue_counter,
        primed,
    })
}

/// Initializes static physical disk metadata and primes English `\PhysicalDisk(*)` PDH counters.
pub(crate) fn init_disk_deferred() -> DiskDeferredData {
    let static_info = query_static_physical_disk_info();
    let pdh = init_disk_pdh();
    DiskDeferredData { static_info, pdh }
}

/// Stateful PDH disk performance collector using locale-independent English counter names.
pub struct DiskCollector {
    pdh: Option<DiskPdhQuery>,
    pdh_scratch: Vec<u8>,
    /// Static `(model, media_type)` cached once by physical disk index (`0`, `1`, ...).
    disk_static_info: FxHashMap<u32, (String, String)>,
    cached_volumes: Vec<LogicalVolumeInfo>,
    ticks_until_volume_refresh: u32,
}

impl DiskCollector {
    /// Initializes a PDH query with English `\PhysicalDisk(*)\...` counters.
    ///
    /// Gracefully degrades to a no-op PDH handle if Windows performance counters are disabled.
    #[must_use]
    pub fn new() -> Self {
        let mut collector = Self::new_deferred();
        collector.attach_deferred(init_disk_deferred());
        collector
    }

    /// Creates a non-blocking collector without initializing PDH or querying disk IOCTLs yet.
    ///
    /// Logical volume capacity/free-space collection works immediately; physical disk throughput
    /// begins as soon as [`Self::attach_deferred`] supplies background-primed handles.
    #[must_use]
    pub fn new_deferred() -> Self {
        Self {
            pdh: None,
            pdh_scratch: Vec::new(),
            disk_static_info: FxHashMap::default(),
            cached_volumes: Vec::new(),
            ticks_until_volume_refresh: 0,
        }
    }

    /// Attaches background-initialized disk static info and PDH counters.
    pub(crate) fn attach_deferred(&mut self, data: DiskDeferredData) {
        self.disk_static_info = data.static_info;
        self.pdh = data.pdh;
    }

    /// Lazily initializes static physical disk metadata and PDH counters when demanded.
    pub fn ensure_pdh(&mut self) {
        if self.pdh.is_none() {
            if self.disk_static_info.is_empty() {
                self.attach_deferred(init_disk_deferred());
            } else {
                self.pdh = init_disk_pdh();
            }
        }
    }

    /// Releases PDH query handles and scratch buffers when disk PDH counters are not needed.
    pub fn release_pdh(&mut self) {
        self.pdh = None;
        self.pdh_scratch = Vec::new();
    }

    /// Forces the next [`Self::collect`] tick to refresh logical volume capacities immediately.
    pub fn invalidate_volume_cache(&mut self) {
        self.ticks_until_volume_refresh = 0;
    }

    /// Collects live physical disk throughput/activity and logical volume capacities.
    #[must_use]
    pub fn collect(&mut self) -> DiskTelemetry {
        if self.ticks_until_volume_refresh == 0 || self.cached_volumes.is_empty() {
            self.cached_volumes = collect_logical_volumes();
            self.ticks_until_volume_refresh = VOLUME_REFRESH_STRIDE;
        }
        self.ticks_until_volume_refresh = self.ticks_until_volume_refresh.saturating_sub(1);
        let volumes = self.cached_volumes.clone();
        let mut out = DiskTelemetry {
            volumes,
            ..DiskTelemetry::default()
        };

        let Some(pdh) = self.pdh.as_mut() else {
            return out;
        };

        // SAFETY: `pdh.query` is a valid open PDH query handle.
        if unsafe { PdhCollectQueryData(pdh.query.raw()) } != ERROR_SUCCESS {
            return out;
        }
        if !pdh.primed {
            pdh.primed = true;
            return out;
        }

        let active_map = read_pdh_array_with_buf(pdh.active_counter, &mut self.pdh_scratch);
        let read_map = read_pdh_array_with_buf(pdh.read_counter, &mut self.pdh_scratch);
        let write_map = read_pdh_array_with_buf(pdh.write_counter, &mut self.pdh_scratch);
        let latency_map = read_pdh_array_with_buf(pdh.latency_counter, &mut self.pdh_scratch);
        let queue_map = read_pdh_array_with_buf(pdh.queue_counter, &mut self.pdh_scratch);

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
                let disk_idx = name
                    .split_whitespace()
                    .next()
                    .and_then(|tok| tok.parse::<u32>().ok());
                let (model, media_type) = disk_idx
                    .and_then(|idx| self.disk_static_info.get(&idx))
                    .cloned()
                    .unwrap_or_default();
                out.disks.push(PhysicalDiskTelemetry {
                    name,
                    model,
                    media_type,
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

fn query_static_physical_disk_info() -> FxHashMap<u32, (String, String)> {
    let mut map = FxHashMap::default();
    let enum_path = to_wide_null(r"SYSTEM\CurrentControlSet\Services\disk\Enum");
    let mut raw_key = null_mut();
    // SAFETY: Read-only registry open on well-known disk enum key.
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            enum_path.as_ptr(),
            0,
            KEY_READ,
            &mut raw_key,
        )
    } != 0
    {
        return map;
    }
    let Some(enum_key) = OwnedRegKey::new(raw_key) else {
        return map;
    };

    for idx in 0..32u32 {
        let val_name = idx.to_string();
        let Some(pnp_id) = query_reg_sz(enum_key.raw(), &val_name) else {
            continue;
        };
        let dev_path = format!(r"SYSTEM\CurrentControlSet\Enum\{pnp_id}");
        let model = query_reg_sz_at_hklm(&dev_path, "FriendlyName")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| parse_model_from_pnp_id(&pnp_id));
        let is_nvme = pnp_id.to_ascii_uppercase().contains("NVME");
        let media_type = if is_nvme {
            "SSD (NVMe)".to_string()
        } else {
            match query_disk_seek_penalty(idx) {
                Some(false) => "SSD".to_string(),
                Some(true) => "HDD".to_string(),
                None => String::new(),
            }
        };
        map.insert(idx, (model, media_type));
    }
    map
}

fn parse_model_from_pnp_id(pnp_id: &str) -> String {
    // e.g. `SCSI\Disk&Ven_NVMe&Prod_KINGSTON_SNV3S10\...`
    if let Some(prod_idx) = pnp_id.find("Prod_") {
        let rest = &pnp_id[prod_idx + 5..];
        let end = rest.find(['\\', '&']).unwrap_or(rest.len());
        return rest[..end].replace('_', " ").trim().to_string();
    }
    String::new()
}

fn query_reg_sz_at_hklm(subkey: &str, value_name: &str) -> Option<String> {
    let wide = to_wide_null(subkey);
    let mut raw_key = null_mut();
    // SAFETY: Standard read-only registry open.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide.as_ptr(), 0, KEY_READ, &mut raw_key) } != 0 {
        return None;
    }
    let key = OwnedRegKey::new(raw_key)?;
    query_reg_sz(key.raw(), value_name)
}

fn query_reg_sz(
    key: windows_sys::Win32::System::Registry::HKEY,
    value_name: &str,
) -> Option<String> {
    let val_wide = to_wide_null(value_name);
    let mut reg_type = 0u32;
    let mut buf = vec![0u16; 256];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` holds `bytes` writable bytes.
    let rc = unsafe {
        RegQueryValueExW(
            key,
            val_wide.as_ptr(),
            null(),
            &mut reg_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut bytes,
        )
    };
    if rc == 0 && reg_type == REG_SZ {
        let count = ((bytes as usize) / 2).min(buf.len());
        Some(from_wide_null(&buf[..count]).trim().to_string())
    } else {
        None
    }
}

fn query_disk_seek_penalty(disk_index: u32) -> Option<bool> {
    let path = to_wide_null(format!(r"\\.\PhysicalDrive{disk_index}"));
    // Zero desired access (`0`) allows `IOCTL_STORAGE_QUERY_PROPERTY` without admin rights.
    // SAFETY: Valid NUL-terminated device path.
    let raw = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    let handle = OwnedHandle::new(raw)?;
    let query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_SEEK_PENALTY_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0],
    };
    let mut desc = DeviceSeekPenaltyDescriptor {
        version: 0,
        size: 0,
        incurs_seek_penalty: 0,
    };
    let mut bytes_ret = 0u32;
    // SAFETY: Input/output structs match `STORAGE_PROPERTY_QUERY` & `DEVICE_SEEK_PENALTY_DESCRIPTOR`.
    let ok = unsafe {
        DeviceIoControl(
            handle.raw(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&query as *const StoragePropertyQuery).cast::<c_void>(),
            size_of::<StoragePropertyQuery>() as u32,
            (&mut desc as *mut DeviceSeekPenaltyDescriptor).cast::<c_void>(),
            size_of::<DeviceSeekPenaltyDescriptor>() as u32,
            &mut bytes_ret,
            null_mut(),
        )
    };
    if ok != 0 && bytes_ret as usize >= size_of::<DeviceSeekPenaltyDescriptor>() {
        Some(desc.incurs_seek_penalty != 0)
    } else {
        None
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

/// Iterates over every formatted PDH array item without allocating a `HashMap` or per-item `String`s,
/// reusing a single UTF-8 scratch buffer for instance names.
pub(crate) fn for_each_pdh_array_item<F>(counter: PDH_HCOUNTER, raw: &mut Vec<u8>, mut on_item: F)
where
    F: FnMut(&str, f64),
{
    if counter.is_null() {
        return;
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
        return;
    }

    let needed = buf_size as usize;
    if raw.len() < needed {
        raw.resize(needed, 0);
    }
    // SAFETY: `raw` has at least `buf_size` writable bytes.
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
        return;
    }

    let items_ptr = raw.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let mut name_buf = String::with_capacity(96);
    for i in 0..(item_count as usize) {
        // SAFETY: `item_count` entries were populated by PDH inside `raw`.
        let item = unsafe { &*items_ptr.add(i) };
        if item.FmtValue.CStatus == ERROR_SUCCESS {
            // SAFETY: Requested `PDH_FMT_DOUBLE`, so `doubleValue` union variant is active.
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            if value.is_finite() && !item.szName.is_null() {
                name_buf.clear();
                // SAFETY: `szName` points to a NUL-terminated UTF-16 string inside `raw`.
                let mut len = 0usize;
                unsafe {
                    while *item.szName.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(item.szName, len);
                    for decoded in char::decode_utf16(slice.iter().copied()) {
                        name_buf.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
                    }
                }
                on_item(&name_buf, value);
            }
        }
    }
    // Prevent a transient huge spike from pinning excess capacity indefinitely.
    if raw.capacity() > 1024 * 1024 && needed < 256 * 1024 {
        raw.truncate(needed);
        raw.shrink_to(256 * 1024);
    }
}

pub(crate) fn read_pdh_array_with_buf(
    counter: PDH_HCOUNTER,
    raw: &mut Vec<u8>,
) -> FxHashMap<String, f64> {
    let mut result = FxHashMap::default();
    for_each_pdh_array_item(counter, raw, |name, value| {
        result.insert(name.to_string(), value);
    });
    result
}

#[allow(dead_code)]
pub(crate) fn read_pdh_array(counter: PDH_HCOUNTER) -> FxHashMap<String, f64> {
    let mut buf = Vec::new();
    read_pdh_array_with_buf(counter, &mut buf)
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
