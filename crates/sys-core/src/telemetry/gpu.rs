//! GPU telemetry: DXGI adapter & Dedicated/Shared VRAM + PDH 3D/Copy/Video/Compute engine usage.

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use tracing::debug;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
    IDXGIFactory1,
};
use windows::core::Interface;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Performance::{PDH_HCOUNTER, PdhCollectQueryData};

use crate::telemetry::disk::{OwnedPdhQuery, add_english_counter, for_each_pdh_array_item};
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

/// Primed PDH query for `\GPU Engine(*)` and `\GPU Adapter Memory(*)` counters.
pub(crate) struct GpuPdhQuery {
    query: OwnedPdhQuery,
    engine_counter: PDH_HCOUNTER,
    dedicated_mem_counter: PDH_HCOUNTER,
    shared_mem_counter: PDH_HCOUNTER,
    primed: bool,
    ticks_since_open: u32,
}

// SAFETY: `PDH_HCOUNTER` handles belong exclusively to `query` (`OwnedPdhQuery: Send`).
unsafe impl Send for GpuPdhQuery {}

/// Opens and primes GPU PDH engine and adapter-memory counters.
pub(crate) fn init_gpu_pdh() -> Option<GpuPdhQuery> {
    let Some(query) = OwnedPdhQuery::open() else {
        debug!("PdhOpenQueryW failed for GpuCollector; falling back to DXGI-only VRAM");
        return None;
    };
    let raw = query.raw();
    let engine_counter = add_english_counter(raw, r"\GPU Engine(*)\Utilization Percentage");
    let dedicated_mem_counter = add_english_counter(raw, r"\GPU Adapter Memory(*)\Dedicated Usage");
    let shared_mem_counter = add_english_counter(raw, r"\GPU Adapter Memory(*)\Shared Usage");

    // SAFETY: Valid open PDH query handle.
    let primed = unsafe { PdhCollectQueryData(raw) } == ERROR_SUCCESS;
    Some(GpuPdhQuery {
        query,
        engine_counter,
        dedicated_mem_counter,
        shared_mem_counter,
        primed,
        ticks_since_open: 0,
    })
}

/// Stateful GPU collector combining cached DXGI memory budgets with locale-independent PDH GPU Engine counters.
pub struct GpuCollector {
    dxgi_factory: Option<IDXGIFactory1>,
    cached_adapters: Vec<CachedDxgiAdapter>,
    pdh: Option<GpuPdhQuery>,
    pdh_scratch: Vec<u8>,
}

// SAFETY: Owned COM/PDH handles are accessed exclusively from `&mut self` on the poller thread.
unsafe impl Send for GpuCollector {}

impl GpuCollector {
    /// Initializes cached DXGI adapters and GPU PDH counters; gracefully degrades if unavailable.
    #[must_use]
    pub fn new() -> Self {
        let mut this = Self::new_deferred();
        this.refresh_dxgi_adapters();
        this.pdh = init_gpu_pdh();
        this
    }

    /// Creates a non-blocking GPU collector deferring DXGI enumeration to the first `collect()`
    /// call and waiting for [`Self::attach_pdh`] before reading per-engine PDH utilization.
    #[must_use]
    pub fn new_deferred() -> Self {
        Self {
            dxgi_factory: None,
            cached_adapters: Vec::new(),
            pdh: None,
            pdh_scratch: Vec::new(),
        }
    }

    /// Lazily initializes GPU PDH engine and adapter-memory counters when demanded.
    pub fn ensure_pdh(&mut self) {
        if self.pdh.is_none() {
            self.pdh = init_gpu_pdh();
        }
    }

    /// Releases GPU PDH query handles and scratch buffers when GPU PDH counters are not needed.
    pub fn release_pdh(&mut self) {
        self.pdh = None;
        self.pdh_scratch = Vec::new();
    }

    /// Lazily initializes DXGI factory and adapter metadata when demanded.
    pub fn ensure_dxgi(&mut self) {
        self.refresh_dxgi_adapters();
    }

    /// Releases DXGI factory and cached adapter COM interfaces when DXGI telemetry is not needed.
    pub fn release_dxgi(&mut self) {
        self.dxgi_factory = None;
        self.cached_adapters.clear();
        self.cached_adapters.shrink_to_fit();
    }

    fn recycle_pdh_query(&mut self) {
        // Drop old handle BEFORE opening replacement so `pdh.dll` frees exited process descriptors.
        self.pdh = None;
        self.pdh = init_gpu_pdh();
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
        self.collect_with_options(true)
    }

    /// Collects GPU PDH utilization and optionally DXGI adapter VRAM stats.
    #[must_use]
    pub fn collect_with_options(&mut self, use_dxgi: bool) -> GpuTelemetry {
        let adapters: Vec<GpuAdapterTelemetry> = if use_dxgi {
            self.refresh_dxgi_adapters();
            self.cached_adapters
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
                .collect()
        } else {
            Vec::new()
        };

        let mut acc = GpuPdhAccumulator::default();

        let mut recycle_needed = false;
        if let Some(pdh) = self.pdh.as_mut() {
            // SAFETY: Valid open PDH query handle.
            let ok = unsafe { PdhCollectQueryData(pdh.query.raw()) } == ERROR_SUCCESS;
            if ok && pdh.primed {
                for_each_pdh_array_item(pdh.engine_counter, &mut self.pdh_scratch, |inst, val| {
                    acc.record_engine_sample(inst, val);
                });

                for_each_pdh_array_item(
                    pdh.dedicated_mem_counter,
                    &mut self.pdh_scratch,
                    |inst, val| {
                        acc.record_dedicated_memory(inst, val);
                    },
                );
                for_each_pdh_array_item(
                    pdh.shared_mem_counter,
                    &mut self.pdh_scratch,
                    |inst, val| {
                        acc.record_shared_memory(inst, val);
                    },
                );

                pdh.ticks_since_open = pdh.ticks_since_open.saturating_add(1);
                recycle_needed = pdh.ticks_since_open >= GPU_PDH_RECYCLE_INTERVAL_TICKS;
            } else if ok {
                pdh.primed = true;
            }
        }
        if recycle_needed {
            self.recycle_pdh_query();
        }

        acc.finish(adapters)
    }
}

/// Pure accumulator joining PDH `\GPU Engine(*)` and `\GPU Adapter Memory(*)` counters
/// onto DXGI adapters strictly keyed by `(luid_high, luid_low)`.
#[derive(Default)]
struct GpuPdhAccumulator {
    engine_totals: FxHashMap<(i32, u32), EngineBuckets>,
    per_process_gpu: FxHashMap<u32, f32>,
    pdh_dedicated: FxHashMap<(i32, u32), u64>,
    pdh_shared: FxHashMap<(i32, u32), u64>,
}

impl GpuPdhAccumulator {
    fn record_engine_sample(&mut self, instance: &str, value: f64) {
        if !value.is_finite() || value <= 0.0 {
            return;
        }
        if let Some(parsed) = parse_gpu_engine_instance(instance) {
            let v = value as f32;
            let bucket = self
                .engine_totals
                .entry((parsed.luid_high, parsed.luid_low))
                .or_default();
            bucket.add(parsed.engine_type, v);

            if parsed.pid != 0 {
                let entry = self.per_process_gpu.entry(parsed.pid).or_insert(0.0);
                *entry = (*entry + v).min(100.0);
            }
        }
    }

    fn record_dedicated_memory(&mut self, instance: &str, value: f64) {
        if !value.is_finite() || value <= 0.0 {
            return;
        }
        if let Some((hi, lo)) = parse_luid_from_instance(instance) {
            let bytes = value as u64;
            let entry = self.pdh_dedicated.entry((hi, lo)).or_insert(0);
            *entry = entry.saturating_add(bytes);
        }
    }

    fn record_shared_memory(&mut self, instance: &str, value: f64) {
        if !value.is_finite() || value <= 0.0 {
            return;
        }
        if let Some((hi, lo)) = parse_luid_from_instance(instance) {
            let bytes = value as u64;
            let entry = self.pdh_shared.entry((hi, lo)).or_insert(0);
            *entry = entry.saturating_add(bytes);
        }
    }

    fn finish(self, mut adapters: Vec<GpuAdapterTelemetry>) -> GpuTelemetry {
        let mut max_overall = 0.0f32;
        for adapter in &mut adapters {
            let luid_key = (adapter.luid_high, adapter.luid_low);
            if let Some(&ded) = self.pdh_dedicated.get(&luid_key) {
                adapter.dedicated_vram_used_bytes = adapter.dedicated_vram_used_bytes.max(ded);
            }
            if let Some(&shr) = self.pdh_shared.get(&luid_key) {
                adapter.shared_vram_used_bytes = adapter.shared_vram_used_bytes.max(shr);
            }

            if let Some(b) = self.engine_totals.get(&luid_key) {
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

        if adapters.is_empty() {
            for b in self.engine_totals.values() {
                let overall = b
                    .eng_3d
                    .clamp(0.0, 100.0)
                    .max(b.copy.clamp(0.0, 100.0))
                    .max(b.video_decode.clamp(0.0, 100.0))
                    .max(b.video_encode.clamp(0.0, 100.0))
                    .max(b.compute.clamp(0.0, 100.0));
                max_overall = max_overall.max(overall);
            }
        }

        GpuTelemetry {
            overall_percent: max_overall,
            adapters,
            per_process_gpu_percent: self.per_process_gpu,
        }
    }
}

impl Default for GpuCollector {
    fn default() -> Self {
        Self::new()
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
    let mut seen_luids: FxHashSet<(i32, u32)> = FxHashSet::default();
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
        let luid_key = (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
        if !seen_luids.insert(luid_key) {
            continue;
        }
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
    let raw_engine_type = &instance[eng_idx + "_engtype_".len()..];
    // Strip optional PDH duplicate-instance suffix (e.g. `3D#1` -> `3D`).
    let engine_type = raw_engine_type.split('#').next().unwrap_or(raw_engine_type);
    Some(ParsedGpuEngine {
        pid,
        luid_high,
        luid_low,
        engine_type,
    })
}

/// Parses `luid_0xHHHHHHHH_0xLLLLLLLL` out of a PDH GPU instance name.
fn parse_luid_from_instance(instance: &str) -> Option<(i32, u32)> {
    let idx = instance
        .find("luid_0x")
        .or_else(|| instance.find("luid_0X"))?;
    let rest = &instance[idx + "luid_0x".len()..];
    let mut parts = rest.split('_');
    let high_hex = parts.next()?;
    let low_raw = parts.next()?;
    let low_part = low_raw
        .strip_prefix("0x")
        .or_else(|| low_raw.strip_prefix("0X"))?;
    let high = u32::from_str_radix(high_hex, 16).ok()? as i32;
    let low = u32::from_str_radix(low_part, 16).ok()?;
    Some((high, low))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-3
    }

    #[test]
    fn parses_gpu_engine_and_luid_instance_names() {
        let inst = "pid_4321_luid_0x00000000_0x0001A2B3_phys_0_eng_0_engtype_3D";
        let parsed = parse_gpu_engine_instance(inst).expect("valid GPU instance must parse");
        assert_eq!(parsed.pid, 4321);
        assert_eq!(parsed.luid_high, 0);
        assert_eq!(parsed.luid_low, 0x0001_A2B3);
        assert_eq!(parsed.engine_type, "3D");

        // Duplicate PDH `#1` suffix and negative signed `luid_high` (`0xFFFFFFFF` -> -1).
        let dup_inst = "pid_9000_luid_0xFFFFFFFF_0x0000BEEF_phys_0_eng_2_engtype_3D#1";
        let dup = parse_gpu_engine_instance(dup_inst).expect("duplicate suffix must parse");
        assert_eq!(dup.pid, 9000);
        assert_eq!(dup.luid_high, -1);
        assert_eq!(dup.luid_low, 0xBEEF);
        assert_eq!(dup.engine_type, "3D");

        let mem_inst = "luid_0x00000001_0x0000ABCD_phys_0";
        assert_eq!(parse_luid_from_instance(mem_inst), Some((1, 0xABCD)));
    }

    #[test]
    fn multi_gpu_attribution_isolates_igpu_and_dgpu_without_cross_contamination() {
        let igpu = GpuAdapterTelemetry {
            name: "AMD Radeon(TM) Graphics".to_string(),
            vendor_id: 0x1002,
            device_id: 0x164E,
            luid_high: 0,
            luid_low: 0x0001_1000,
            dedicated_vram_used_bytes: 200 * 1024 * 1024, // DXGI baseline
            dedicated_vram_total_bytes: 512 * 1024 * 1024,
            shared_vram_used_bytes: 100 * 1024 * 1024,
            shared_vram_total_bytes: 16 * 1024 * 1024 * 1024,
            ..GpuAdapterTelemetry::default()
        };
        let dgpu = GpuAdapterTelemetry {
            name: "NVIDIA GeForce RTX 4070".to_string(),
            vendor_id: 0x10DE,
            device_id: 0x2786,
            luid_high: 0,
            luid_low: 0x0002_2000,
            dedicated_vram_used_bytes: 128 * 1024 * 1024,
            dedicated_vram_total_bytes: 12 * 1024 * 1024 * 1024,
            shared_vram_used_bytes: 64 * 1024 * 1024,
            shared_vram_total_bytes: 16 * 1024 * 1024 * 1024,
            ..GpuAdapterTelemetry::default()
        };
        let egpu = GpuAdapterTelemetry {
            name: "Intel(R) Arc(TM) A770".to_string(),
            vendor_id: 0x8086,
            device_id: 0x56A0,
            luid_high: 1,
            luid_low: 0x0001_1000, // Same luid_low as iGPU, distinct luid_high!
            dedicated_vram_total_bytes: 16 * 1024 * 1024 * 1024,
            shared_vram_total_bytes: 16 * 1024 * 1024 * 1024,
            ..GpuAdapterTelemetry::default()
        };

        let mut acc = GpuPdhAccumulator::default();

        // iGPU (0, 0x11000): PID 1001 video decode + PID 2002 desktop 3D + PID 0 kernel copy
        acc.record_engine_sample(
            "pid_1001_luid_0x00000000_0x00011000_phys_0_eng_3_engtype_VideoDecode",
            22.5,
        );
        acc.record_engine_sample(
            "pid_2002_luid_0x00000000_0x00011000_phys_0_eng_0_engtype_3D",
            14.0,
        );
        acc.record_engine_sample(
            "pid_0_luid_0x00000000_0x00011000_phys_0_eng_1_engtype_Copy",
            8.0,
        );

        // dGPU (0, 0x22000): PID 1001 (hybrid app!) 3D + PID 3003 game 3D + Compute/CUDA + VideoEncode
        acc.record_engine_sample(
            "pid_1001_luid_0x00000000_0x00022000_phys_0_eng_0_engtype_3D",
            45.5,
        );
        acc.record_engine_sample(
            "pid_3003_luid_0x00000000_0x00022000_phys_0_eng_0_engtype_3D#1",
            31.0,
        );
        acc.record_engine_sample(
            "pid_3003_luid_0x00000000_0x00022000_phys_0_eng_4_engtype_Cuda",
            60.0,
        );
        acc.record_engine_sample(
            "pid_3003_luid_0x00000000_0x00022000_phys_0_eng_5_engtype_VideoEncode",
            19.0,
        );

        // 3rd adapter (1, 0x11000): shares luid_low with iGPU, MUST NOT bleed into iGPU!
        acc.record_engine_sample(
            "pid_4004_luid_0x00000001_0x00011000_phys_0_eng_0_engtype_Compute_0",
            50.0,
        );

        // Orphaned LUID & malformed / non-finite values must be ignored cleanly.
        acc.record_engine_sample(
            "pid_5005_luid_0x00000009_0x00099999_phys_0_eng_0_engtype_3D",
            88.0,
        );
        acc.record_engine_sample(
            "pid_2002_luid_0x00000000_0x00011000_phys_0_eng_0_engtype_3D",
            f64::NAN,
        );
        acc.record_engine_sample(
            "pid_2002_luid_0x00000000_0x00011000_phys_0_eng_0_engtype_3D",
            f64::INFINITY,
        );
        acc.record_engine_sample(
            "pid_2002_luid_0x00000000_0x00011000_phys_0_eng_0_engtype_3D",
            -5.0,
        );

        // Per-LUID VRAM samples (including multi-node phys_0 + phys_1 sum on dGPU)
        acc.record_dedicated_memory("luid_0x00000000_0x00011000_phys_0", 150.0 * 1024.0 * 1024.0);
        acc.record_shared_memory("luid_0x00000000_0x00011000_phys_0", 900.0 * 1024.0 * 1024.0);

        acc.record_dedicated_memory(
            "luid_0x00000000_0x00022000_phys_0",
            4096.0 * 1024.0 * 1024.0,
        );
        acc.record_dedicated_memory("luid_0x00000000_0x00022000_phys_1", 512.0 * 1024.0 * 1024.0);
        acc.record_shared_memory("luid_0x00000000_0x00022000_phys_0", 256.0 * 1024.0 * 1024.0);

        acc.record_dedicated_memory(
            "luid_0x00000001_0x00011000_phys_0",
            1024.0 * 1024.0 * 1024.0,
        );
        acc.record_dedicated_memory("luid_0x00000000_0x00011000_phys_0", f64::NAN);

        let telemetry = acc.finish(vec![igpu, dgpu, egpu]);
        assert_eq!(telemetry.adapters.len(), 3);

        // Adapter 0: iGPU
        let a0 = &telemetry.adapters[0];
        assert!(approx_eq(a0.engine_3d_percent, 14.0));
        assert!(approx_eq(a0.engine_copy_percent, 8.0));
        assert!(approx_eq(a0.engine_video_decode_percent, 22.5));
        assert!(approx_eq(a0.engine_video_encode_percent, 0.0));
        assert!(approx_eq(a0.engine_compute_percent, 0.0));
        assert!(approx_eq(a0.overall_percent, 22.5));
        // DXGI dedicated (200 MiB) > PDH dedicated (150 MiB) -> keeps 200 MiB; PDH shared (900 MiB) wins
        assert_eq!(a0.dedicated_vram_used_bytes, 200 * 1024 * 1024);
        assert_eq!(a0.shared_vram_used_bytes, 900 * 1024 * 1024);

        // Adapter 1: dGPU
        let a1 = &telemetry.adapters[1];
        assert!(approx_eq(a1.engine_3d_percent, 76.5));
        assert!(approx_eq(a1.engine_copy_percent, 0.0));
        assert!(approx_eq(a1.engine_video_decode_percent, 0.0));
        assert!(approx_eq(a1.engine_video_encode_percent, 19.0));
        assert!(approx_eq(a1.engine_compute_percent, 60.0));
        assert!(approx_eq(a1.overall_percent, 76.5));
        // Multi-node PDH dedicated (4096 + 512 MiB) > DXGI (128 MiB)
        assert_eq!(a1.dedicated_vram_used_bytes, (4096 + 512) * 1024 * 1024);
        assert_eq!(a1.shared_vram_used_bytes, 256 * 1024 * 1024);

        // Adapter 2: eGPU (distinct luid_high=1)
        let a2 = &telemetry.adapters[2];
        assert!(approx_eq(a2.engine_3d_percent, 0.0));
        assert!(approx_eq(a2.engine_compute_percent, 50.0));
        assert!(approx_eq(a2.overall_percent, 50.0));
        assert_eq!(a2.dedicated_vram_used_bytes, 1024 * 1024 * 1024);

        // System-wide overall GPU% = max across all adapters (dGPU 76.5%).
        assert!(approx_eq(telemetry.overall_percent, 76.5));

        // Per-PID GPU% aggregation across adapters & engines:
        // - PID 0 excluded
        assert!(!telemetry.per_process_gpu_percent.contains_key(&0));
        // - PID 1001 spans iGPU (22.5%) + dGPU (45.5%) = 68.0%
        assert!(approx_eq(telemetry.per_process_gpu_percent[&1001], 68.0));
        // - PID 2002 only on iGPU = 14.0%
        assert!(approx_eq(telemetry.per_process_gpu_percent[&2002], 14.0));
        // - PID 3003 on dGPU (31 + 60 + 19 = 110 -> clamped to 100.0%)
        assert!(approx_eq(telemetry.per_process_gpu_percent[&3003], 100.0));
        // - PID 4004 only on 3rd GPU = 50.0%
        assert!(approx_eq(telemetry.per_process_gpu_percent[&4004], 50.0));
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
