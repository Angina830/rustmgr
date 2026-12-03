//! GPU telemetry: DXGI adapter & Dedicated/Shared VRAM + PDH 3D/Copy/Video/Compute engine usage.

use std::ptr::{null, null_mut};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tracing::debug;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
    IDXGIFactory1,
};
use windows::core::Interface;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Performance::{
    PDH_HCOUNTER, PDH_HQUERY, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
};

use crate::telemetry::disk::{add_english_counter, for_each_pdh_array_item};
use crate::win32::strings::from_wide_null;

/// Recycle the wildcard `\GPU Engine(*)` PDH query periodically so Windows `pdh.dll`
/// releases internal counter descriptors for exited processes (prevents long-run RAM growth).
const GPU_PDH_RECYCLE_INTERVAL_TICKS: u32 = 120;

/// Cached DXGI adapter metadata & live `IDXGIAdapter3` handle so we don't call
/// `CreateDXGIFactory1` on every 1-second tick.
struct CachedDxgiAdapter {
    name: String,
    vendor_id: u32,
    device_id: u32,
    luid_high: i32,
    luid_low: u32,
    dedicated_vram_total_bytes: u64,
    shared_vram_total_bytes: u64,
    adapter3: Option<IDXGIAdapter3>,
}

/// Per-GPU-adapter VRAM & engine utilization telemetry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuAdapterTelemetry {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub luid_high: i32,
    pub luid_low: u32,
    pub dedicated_vram_used_bytes: u64,
    pub dedicated_vram_total_bytes: u64,
    pub shared_vram_used_bytes: u64,
    pub shared_vram_total_bytes: u64,
    /// Overall GPU utilization (`max` of engine utilizations, matching Windows Task Manager).
    pub overall_percent: f32,
    pub engine_3d_percent: f32,
    pub engine_copy_percent: f32,
    pub engine_video_decode_percent: f32,
    pub engine_video_encode_percent: f32,
    pub engine_compute_percent: f32,
}

/// System-wide GPU telemetry snapshot including per-adapter stats and per-process GPU%.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuTelemetry {
    pub overall_percent: f32,
    pub adapters: Vec<GpuAdapterTelemetry>,
    /// Per-PID aggregate GPU engine utilization (`0.0..=100.0`).
    pub per_process_gpu_percent: FxHashMap<u32, f32>,
}

/// Stateful GPU collector combining cached DXGI memory budgets with locale-independent PDH GPU Engine counters.
pub struct GpuCollector {
    dxgi_factory: Option<IDXGIFactory1>,
    cached_adapters: Vec<CachedDxgiAdapter>,
    pdh_query: PDH_HQUERY,
    engine_counter: PDH_HCOUNTER,
    dedicated_mem_counter: PDH_HCOUNTER,
    shared_mem_counter: PDH_HCOUNTER,
    primed: bool,
    ticks_since_pdh_open: u32,
    pdh_scratch: Vec<u8>,
}

// SAFETY: Owned COM/PDH handles are accessed exclusively from `&mut self` on the poller thread.
unsafe impl Send for GpuCollector {}

impl GpuCollector {
    /// Initializes cached DXGI adapters and GPU PDH counters; gracefully degrades if unavailable.
    #[must_use]
    pub fn new() -> Self {
        let mut this = Self {
            dxgi_factory: None,
            cached_adapters: Vec::new(),
            pdh_query: null_mut(),
            engine_counter: null_mut(),
            dedicated_mem_counter: null_mut(),
            shared_mem_counter: null_mut(),
            primed: false,
            ticks_since_pdh_open: 0,
            pdh_scratch: Vec::with_capacity(64 * 1024),
        };
        this.refresh_dxgi_adapters();
        this.open_pdh_query();
        this
    }

    fn close_pdh_query(&mut self) {
        if !self.pdh_query.is_null() {
            // SAFETY: Closes owned PDH query handle once.
            unsafe {
                PdhCloseQuery(self.pdh_query);
            }
            self.pdh_query = null_mut();
            self.engine_counter = null_mut();
            self.dedicated_mem_counter = null_mut();
            self.shared_mem_counter = null_mut();
            self.primed = false;
        }
    }

    fn open_pdh_query(&mut self) {
        self.close_pdh_query();
        let mut query: PDH_HQUERY = null_mut();
        // SAFETY: Standard PDH query initialization.
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != ERROR_SUCCESS {
            debug!("PdhOpenQueryW failed for GpuCollector; falling back to DXGI-only VRAM");
            return;
        }
        let engine_counter = add_english_counter(query, r"\GPU Engine(*)\Utilization Percentage");
        let dedicated_mem_counter =
            add_english_counter(query, r"\GPU Adapter Memory(*)\Dedicated Usage");
        let shared_mem_counter = add_english_counter(query, r"\GPU Adapter Memory(*)\Shared Usage");

        // SAFETY: Valid open PDH query handle.
        let primed = unsafe { PdhCollectQueryData(query) } == ERROR_SUCCESS;
        self.pdh_query = query;
        self.engine_counter = engine_counter;
        self.dedicated_mem_counter = dedicated_mem_counter;
        self.shared_mem_counter = shared_mem_counter;
        self.primed = primed;
        self.ticks_since_pdh_open = 0;
    }

    fn refresh_dxgi_adapters(&mut self) {
        let still_current = self
            .dxgi_factory
            .as_ref()
            // SAFETY: Valid `IDXGIFactory1` COM interface.
            .is_some_and(|f| unsafe { f.IsCurrent() }.as_bool());
        if still_current && !self.cached_adapters.is_empty() {
            return;
        }
        self.cached_adapters.clear();
        self.dxgi_factory = None;

        // SAFETY: Standard COM factory creation with no external preconditions.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return;
        };
        self.cached_adapters = enumerate_dxgi_adapters(&factory);
        self.dxgi_factory = Some(factory);
    }

    /// Collects DXGI adapter VRAM stats and PDH engine utilization (3D/Copy/Video/Compute).
    #[must_use]
    pub fn collect(&mut self) -> GpuTelemetry {
        self.refresh_dxgi_adapters();

        let mut adapters: Vec<GpuAdapterTelemetry> = self
            .cached_adapters
            .iter()
            .map(|c| {
                let (mut dedicated_used, mut shared_used) = (0u64, 0u64);
                if let Some(ref adapter3) = c.adapter3 {
                    let mut local_info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                    // SAFETY: Valid `IDXGIAdapter3` and output struct.
                    if unsafe {
                        adapter3.QueryVideoMemoryInfo(
                            0,
                            DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                            &mut local_info,
                        )
                    }
                    .is_ok()
                    {
                        dedicated_used = local_info.CurrentUsage;
                    }
                    let mut non_local_info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                    // SAFETY: Valid `IDXGIAdapter3` and output struct.
                    if unsafe {
                        adapter3.QueryVideoMemoryInfo(
                            0,
                            DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
                            &mut non_local_info,
                        )
                    }
                    .is_ok()
                    {
                        shared_used = non_local_info.CurrentUsage;
                    }
                }
                GpuAdapterTelemetry {
                    name: c.name.clone(),
                    vendor_id: c.vendor_id,
                    device_id: c.device_id,
                    luid_high: c.luid_high,
                    luid_low: c.luid_low,
                    dedicated_vram_used_bytes: dedicated_used,
                    dedicated_vram_total_bytes: c.dedicated_vram_total_bytes,
                    shared_vram_used_bytes: shared_used,
                    shared_vram_total_bytes: c.shared_vram_total_bytes,
                    ..GpuAdapterTelemetry::default()
                }
            })
            .collect();

        // Maps `(luid_high, luid_low)` -> per-engine sum.
        let mut engine_totals: FxHashMap<(i32, u32), EngineBuckets> = FxHashMap::default();
        let mut per_process_gpu: FxHashMap<u32, f32> = FxHashMap::default();
        let mut pdh_dedicated: FxHashMap<(i32, u32), u64> = FxHashMap::default();
        let mut pdh_shared: FxHashMap<(i32, u32), u64> = FxHashMap::default();

        if !self.pdh_query.is_null() {
            // SAFETY: Valid open PDH query handle.
            let ok = unsafe { PdhCollectQueryData(self.pdh_query) } == ERROR_SUCCESS;
            if ok && self.primed {
                for_each_pdh_array_item(self.engine_counter, &mut self.pdh_scratch, |inst, val| {
                    if val <= 0.0 {
                        return;
                    }
                    if let Some(parsed) = parse_gpu_engine_instance(inst) {
                        let v = val as f32;
                        let bucket = engine_totals
                            .entry((parsed.luid_high, parsed.luid_low))
                            .or_default();
                        bucket.add(parsed.engine_type, v);

                        if parsed.pid != 0 {
                            let entry = per_process_gpu.entry(parsed.pid).or_insert(0.0);
                            *entry = (*entry + v).min(100.0);
                        }
                    }
                });

                for_each_pdh_array_item(
                    self.dedicated_mem_counter,
                    &mut self.pdh_scratch,
                    |inst, val| {
                        if let Some((hi, lo)) = parse_luid_from_instance(inst) {
                            pdh_dedicated.insert((hi, lo), val.max(0.0) as u64);
                        }
                    },
                );
                for_each_pdh_array_item(
                    self.shared_mem_counter,
                    &mut self.pdh_scratch,
                    |inst, val| {
                        if let Some((hi, lo)) = parse_luid_from_instance(inst) {
                            pdh_shared.insert((hi, lo), val.max(0.0) as u64);
                        }
                    },
                );

                self.ticks_since_pdh_open = self.ticks_since_pdh_open.saturating_add(1);
                if self.ticks_since_pdh_open >= GPU_PDH_RECYCLE_INTERVAL_TICKS {
                    self.open_pdh_query();
                }
            } else if ok {
                self.primed = true;
            }
        }

        let mut max_overall = 0.0f32;
        for adapter in &mut adapters {
            let luid_key = (adapter.luid_high, adapter.luid_low);
            if let Some(&ded) = pdh_dedicated.get(&luid_key) {
                adapter.dedicated_vram_used_bytes = adapter.dedicated_vram_used_bytes.max(ded);
            }
            if let Some(&shr) = pdh_shared.get(&luid_key) {
                adapter.shared_vram_used_bytes = adapter.shared_vram_used_bytes.max(shr);
            }

            if let Some(b) = engine_totals.get(&luid_key) {
                adapter.engine_3d_percent = b.eng_3d.clamp(0.0, 100.0);
                adapter.engine_copy_percent = b.copy.clamp(0.0, 100.0);
                adapter.engine_video_decode_percent = b.video_decode.clamp(0.0, 100.0);
                adapter.engine_video_encode_percent = b.video_encode.clamp(0.0, 100.0);
                adapter.engine_compute_percent = b.compute.clamp(0.0, 100.0);
                adapter.overall_percent = adapter
                    .engine_3d_percent
                    .max(adapter.engine_copy_percent)
                    .max(adapter.engine_video_decode_percent)
                    .max(adapter.engine_video_encode_percent)
                    .max(adapter.engine_compute_percent);
                max_overall = max_overall.max(adapter.overall_percent);
            }
        }

        GpuTelemetry {
            overall_percent: max_overall,
            adapters,
            per_process_gpu_percent: per_process_gpu,
        }
    }
}

impl Default for GpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GpuCollector {
    fn drop(&mut self) {
        self.close_pdh_query();
    }
}

#[derive(Default)]
struct EngineBuckets {
    eng_3d: f32,
    copy: f32,
    video_decode: f32,
    video_encode: f32,
    compute: f32,
}

impl EngineBuckets {
    fn add(&mut self, engtype: &str, value: f32) {
        if engtype.eq_ignore_ascii_case("3d") {
            self.eng_3d += value;
        } else if engtype
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("copy"))
        {
            self.copy += value;
        } else if contains_ascii_case_insensitive(engtype, "videodecode")
            || contains_ascii_case_insensitive(engtype, "video decode")
        {
            self.video_decode += value;
        } else if contains_ascii_case_insensitive(engtype, "videoencode")
            || contains_ascii_case_insensitive(engtype, "video encode")
        {
            self.video_encode += value;
        } else if contains_ascii_case_insensitive(engtype, "compute")
            || contains_ascii_case_insensitive(engtype, "cuda")
        {
            self.compute += value;
        }
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if hb.len() < nb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn enumerate_dxgi_adapters(factory: &IDXGIFactory1) -> Vec<CachedDxgiAdapter> {
    let mut hardware = Vec::new();
    let mut software = Vec::new();
    let mut index = 0u32;

    loop {
        // SAFETY: `EnumAdapters1` iterates adapters until `DXGI_ERROR_NOT_FOUND`.
        let Ok(adapter1) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        index += 1;

        // SAFETY: Valid COM interface pointer.
        let Ok(desc) = (unsafe { adapter1.GetDesc1() }) else {
            continue;
        };
        let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        let adapter3 = adapter1.cast::<IDXGIAdapter3>().ok();

        let entry = CachedDxgiAdapter {
            name: from_wide_null(&desc.Description),
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            luid_high: desc.AdapterLuid.HighPart,
            luid_low: desc.AdapterLuid.LowPart,
            dedicated_vram_total_bytes: desc.DedicatedVideoMemory as u64,
            shared_vram_total_bytes: desc.SharedSystemMemory as u64,
            adapter3,
        };

        if is_software {
            software.push(entry);
        } else {
            hardware.push(entry);
        }
    }

    if hardware.is_empty() {
        software
    } else {
        hardware
    }
}

struct ParsedGpuEngine<'a> {
    pid: u32,
    luid_high: i32,
    luid_low: u32,
    engine_type: &'a str,
}

/// Parses a Windows PDH `\GPU Engine(*)` instance name such as:
/// `pid_1234_luid_0x00000000_0x00012345_phys_0_eng_0_engtype_3D`
fn parse_gpu_engine_instance(instance: &str) -> Option<ParsedGpuEngine<'_>> {
    let (luid_high, luid_low) = parse_luid_from_instance(instance)?;
    let pid = instance
        .strip_prefix("pid_")
        .and_then(|rest| rest.split('_').next())
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let eng_idx = instance.find("_engtype_")?;
    let engine_type = &instance[eng_idx + "_engtype_".len()..];
    Some(ParsedGpuEngine {
        pid,
        luid_high,
        luid_low,
        engine_type,
    })
}

/// Parses `luid_0xHHHHHHHH_0xLLLLLLLL` out of a PDH GPU instance name.
fn parse_luid_from_instance(instance: &str) -> Option<(i32, u32)> {
    let idx = instance.find("luid_0x")?;
    let rest = &instance[idx + "luid_0x".len()..];
    let mut parts = rest.split('_');
    let high_hex = parts.next()?;
    let low_part = parts.next()?.strip_prefix("0x")?;
    let high = u32::from_str_radix(high_hex, 16).ok()? as i32;
    let low = u32::from_str_radix(low_part, 16).ok()?;
    Some((high, low))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gpu_engine_and_luid_instance_names() {
        let inst = "pid_4321_luid_0x00000000_0x0001A2B3_phys_0_eng_0_engtype_3D";
        let parsed = parse_gpu_engine_instance(inst).expect("valid GPU instance must parse");
        assert_eq!(parsed.pid, 4321);
        assert_eq!(parsed.luid_high, 0);
        assert_eq!(parsed.luid_low, 0x0001_A2B3);
        assert_eq!(parsed.engine_type, "3D");

        let mem_inst = "luid_0x00000001_0x0000ABCD_phys_0";
        assert_eq!(parse_luid_from_instance(mem_inst), Some((1, 0xABCD)));
    }

    #[test]
    fn gpu_collector_runs_safely_on_host_machine() {
        let mut collector = GpuCollector::new();
        let snap = collector.collect();
        assert!((0.0..=100.0).contains(&snap.overall_percent));
        for a in &snap.adapters {
            assert!(!a.name.is_empty());
            assert!((0.0..=100.0).contains(&a.overall_percent));
        }
    }
}
