use sys_core::snapshot::SystemSnapshot;

use crate::app::PerfResource;
use crate::format::{
    format_bytes, format_count, format_link_speed, format_mhz, format_network_bps, format_rate,
    format_uptime,
};
use crate::i18n::{Language, tr};

use super::*;

/// Formats a concise multi-line hardware/telemetry summary for copying from Performance view.
#[must_use]
pub(crate) fn format_performance_summary(
    snap: &SystemSnapshot,
    resource: &PerfResource,
    lang: Language,
) -> String {
    let s = tr(lang);
    match resource {
        PerfResource::Cpu => {
            let cpu = &snap.cpu;
            let spd = if cpu.current_speed_mhz > 0 {
                format_mhz(cpu.current_speed_mhz)
            } else {
                format_mhz(cpu.static_info.base_speed_mhz)
            };
            format!(
                "{}: {} ({:.1}%)\nSpeed: {spd} | Cores: {} / {} | Processes: {} | Threads: {} | Handles: {} | Uptime: {}",
                s.perf_cpu,
                cpu.static_info.model_name,
                cpu.total_percent,
                cpu.static_info.physical_cores,
                cpu.static_info.logical_processors,
                format_count(snap.processes.iter().filter(|p| p.pid != 0).count() as u64),
                format_count(u64::from(cpu.thread_count)),
                format_count(u64::from(cpu.handle_count)),
                format_uptime(cpu.uptime_seconds),
            )
        }
        PerfResource::Memory => {
            let mem = &snap.memory;
            format!(
                "{}: {:.1}% ({} / {})\nAvailable: {} | Committed: {} / {} | Cached: {}",
                s.perf_memory,
                mem.usage_percent,
                format_bytes(mem.in_use_bytes),
                format_bytes(mem.total_physical_bytes),
                format_bytes(mem.available_bytes),
                format_bytes(mem.commit_used_bytes),
                format_bytes(mem.commit_limit_bytes),
                format_bytes(mem.cached_bytes),
            )
        }
        PerfResource::Disk(disk_name) => {
            let selected = if disk_name.is_empty() {
                snap.disk.disks.first()
            } else {
                snap.disk
                    .disks
                    .iter()
                    .find(|d| d.name == *disk_name)
                    .or_else(|| snap.disk.disks.first())
            };
            if let Some(d) = selected {
                format!(
                    "{} ({}): {:.1}% active\nModel: {} | Read: {} | Write: {} | Avg response: {:.1} ms",
                    format_disk_title(&d.name, s.perf_disk),
                    d.media_type,
                    d.active_percent,
                    d.model,
                    format_rate(d.read_bytes_per_sec),
                    format_rate(d.write_bytes_per_sec),
                    d.avg_response_ms,
                )
            } else {
                format!(
                    "{}: {:.1}% active | Read: {} | Write: {}",
                    s.perf_disk,
                    snap.disk.total_active_percent,
                    format_rate(snap.disk.total_read_bytes_per_sec),
                    format_rate(snap.disk.total_write_bytes_per_sec),
                )
            }
        }
        PerfResource::Network(luid) => {
            let selected = if *luid == 0 {
                snap.network.interfaces.first()
            } else {
                snap.network
                    .interfaces
                    .iter()
                    .find(|a| a.interface_luid == *luid)
                    .or_else(|| snap.network.interfaces.first())
            };
            if let Some(ad) = selected {
                let name = if ad.alias.is_empty() {
                    &ad.description
                } else {
                    &ad.alias
                };
                format!(
                    "{} ({name}): Receive {} | Send {} | Link: {}",
                    s.perf_network,
                    format_network_bps(ad.recv_bytes_per_sec),
                    format_network_bps(ad.sent_bytes_per_sec),
                    format_link_speed(ad.link_speed_bps),
                )
            } else {
                format!(
                    "{}: Receive {} | Send {}",
                    s.perf_network,
                    format_network_bps(snap.network.total_recv_bytes_per_sec),
                    format_network_bps(snap.network.total_sent_bytes_per_sec),
                )
            }
        }
        PerfResource::Gpu(gpu_idx) => {
            let selected = snap
                .gpu
                .adapters
                .get(*gpu_idx)
                .or_else(|| snap.gpu.adapters.first());
            if let Some(ad) = selected {
                format!(
                    "{} {gpu_idx}: {} ({:.1}%)\nDedicated VRAM: {} / {} | Shared: {} / {}",
                    s.perf_gpu,
                    ad.name,
                    ad.overall_percent,
                    format_bytes(ad.dedicated_vram_used_bytes),
                    format_bytes(ad.dedicated_vram_total_bytes),
                    format_bytes(ad.shared_vram_used_bytes),
                    format_bytes(ad.shared_vram_total_bytes),
                )
            } else {
                format!("{}: {:.1}%", s.perf_gpu, snap.gpu.overall_percent)
            }
        }
    }
}
