use sys_core::snapshot::SystemSnapshot;

use crate::app::PerfResource;
use crate::i18n::Language;

use super::summary::*;
use super::*;

#[test]
fn history_window_label_scales_with_poll_interval() {
    assert_eq!(history_window_label(60, 500, Language::En), "30 seconds");
    assert_eq!(history_window_label(60, 1000, Language::En), "60 seconds");
    assert_eq!(history_window_label(60, 2000, Language::En), "120 seconds");
    assert_eq!(history_window_label(1, 0, Language::En), "1 second");
    assert_eq!(history_window_label(60, 1000, Language::Ru), "60 секунд");
}

#[test]
fn disk_title_and_letters_parse_cleanly() {
    assert_eq!(format_disk_title("1 C:", "Disk"), "Disk 1 (C:)");
    assert_eq!(format_disk_title("0", "Диск"), "Диск 0");
    assert_eq!(format_disk_title("2 D: E:", "Disk"), "Disk 2 (D: E:)");
    assert_eq!(disk_drive_letters("2 D: E:"), vec!['D', 'E']);
    assert!(disk_drive_letters("0").is_empty());
}

#[test]
fn gpu_and_metric_grids_adapt_to_prevent_overlap_and_truncation() {
    // Screenshot 3 width (~544px detail pane at 900px window + collapsed sidebar)
    assert_eq!(gpu_engine_grid_cols(544.0), 3);
    assert_eq!(gpu_vram_grid_cols(544.0), 1);

    // Narrowest 900px window with expanded sidebar (~368px detail pane)
    assert_eq!(gpu_engine_grid_cols(368.0), 2);
    assert_eq!(gpu_vram_grid_cols(368.0), 1);
    assert_eq!(perf_metric_grid_cols(368.0), 2);

    // Default 1260px window with collapsed sidebar (~904px detail pane)
    assert_eq!(gpu_engine_grid_cols(904.0), 5);
    assert_eq!(gpu_vram_grid_cols(904.0), 2);
    assert_eq!(perf_metric_grid_cols(904.0), 3);

    // Disk/Network headers stack below 560px to prevent legend-on-title overlap
    assert!(perf_detail_header_stacks(368.0));
    assert!(perf_detail_header_stacks(544.0));
    assert!(!perf_detail_header_stacks(560.0));
    assert!(!perf_detail_header_stacks(904.0));

    // Logical processors tile grid adapts to narrow panes without crowding `CPU 15 100%`
    assert_eq!(per_core_grid_cols(12, 904.0), 4);
    assert_eq!(per_core_grid_cols(12, 368.0), 3);
    assert_eq!(per_core_grid_cols(24, 368.0), 3);
    assert_eq!(per_core_grid_cols(24, 904.0), 6);
    assert_eq!(per_core_grid_cols(4, 904.0), 2);

    // High-DPI (1080p @ 200% = 960px logical, 1080p @ 150% = 1280px logical) rail width
    assert_eq!(perf_rail_width(960.0, 228.0), PERF_RAIL_WIDTH_COMPACT);
    assert_eq!(perf_rail_width(960.0, 52.0), PERF_RAIL_WIDTH_WIDE);
    assert_eq!(perf_rail_width(1280.0, 228.0), PERF_RAIL_WIDTH_WIDE);
}

#[test]
fn performance_summary_formats_all_five_resources_cleanly() {
    use sys_core::telemetry::{
        GpuAdapterTelemetry, NetworkInterfaceTelemetry, PhysicalDiskTelemetry,
    };

    let mut snap = SystemSnapshot::default();
    snap.cpu.static_info.model_name = "Ryzen 5 5600".to_string();
    snap.cpu.static_info.physical_cores = 6;
    snap.cpu.static_info.logical_processors = 12;
    snap.cpu.total_percent = 14.5;
    snap.cpu.current_speed_mhz = 4200;
    snap.memory.usage_percent = 50.0;
    snap.memory.total_physical_bytes = 32 * 1024 * 1024 * 1024;
    snap.memory.in_use_bytes = 16 * 1024 * 1024 * 1024;
    snap.disk.disks.push(PhysicalDiskTelemetry {
        name: "0 C:".to_string(),
        model: "NVMe SSD".to_string(),
        media_type: "SSD".to_string(),
        active_percent: 3.5,
        read_bytes_per_sec: 1024 * 1024,
        write_bytes_per_sec: 512 * 1024,
        avg_response_ms: 0.4,
        queue_length: 0.0,
    });
    snap.network.interfaces.push(NetworkInterfaceTelemetry {
        interface_luid: 42,
        alias: "Ethernet".to_string(),
        description: "Realtek PCIe".to_string(),
        recv_bytes_per_sec: 125_000,
        sent_bytes_per_sec: 25_000,
        link_speed_bps: 1_000_000_000,
        is_up: true,
        ..NetworkInterfaceTelemetry::default()
    });
    snap.gpu.adapters.push(GpuAdapterTelemetry {
        name: "Radeon RX 6700 XT".to_string(),
        overall_percent: 7.5,
        dedicated_vram_used_bytes: 2 * 1024 * 1024 * 1024,
        dedicated_vram_total_bytes: 12 * 1024 * 1024 * 1024,
        ..GpuAdapterTelemetry::default()
    });

    let cpu_s = format_performance_summary(&snap, &PerfResource::Cpu, Language::En);
    assert!(cpu_s.contains("Ryzen 5 5600") && cpu_s.contains("14.5%"));

    let mem_s = format_performance_summary(&snap, &PerfResource::Memory, Language::En);
    assert!(mem_s.contains("50.0%"));

    let disk_s =
        format_performance_summary(&snap, &PerfResource::Disk("0 C:".to_string()), Language::En);
    assert!(disk_s.contains("NVMe SSD") && disk_s.contains("3.5%"));

    let net_s = format_performance_summary(&snap, &PerfResource::Network(42), Language::En);
    assert!(net_s.contains("Ethernet"));

    let gpu_s = format_performance_summary(&snap, &PerfResource::Gpu(0), Language::En);
    assert!(gpu_s.contains("Radeon RX 6700 XT") && gpu_s.contains("7.5%"));
}

#[test]
fn split_view_thresholds_and_pane_widths_stay_balanced() {
    assert!(!split_view_fits(860.0));
    assert!(!split_view_fits(1099.0));
    assert!(split_view_fits(1100.0));
    assert!(split_view_fits(1260.0));

    let (left, right) = split_pane_widths(1200.0);
    assert!((360.0..=540.0).contains(&right));
    assert!(left >= 660.0);
    assert!((left + right - 1200.0).abs() < 1.0);
}

#[test]
fn split_pane_widths_with_custom_honors_bounds_and_left_floor() {
    // Default (`None`) matches `split_pane_widths`.
    assert_eq!(
        split_pane_widths_with_custom(1200.0, None),
        split_pane_widths(1200.0)
    );

    // Custom width within bounds is preserved.
    let (left, right) = split_pane_widths_with_custom(1400.0, Some(620.0));
    assert_eq!(right, 620.0);
    assert_eq!(left, 780.0);

    // Clamps below `SPLIT_PANE_MIN_W` and above `SPLIT_PANE_MAX_W`.
    assert_eq!(
        split_pane_widths_with_custom(1400.0, Some(150.0)),
        (1100.0, SPLIT_PANE_MIN_W)
    );
    assert_eq!(
        split_pane_widths_with_custom(1400.0, Some(1000.0)),
        (640.0, SPLIT_PANE_MAX_W)
    );

    // Preserves `SPLIT_LEFT_MIN_W` (380 px) on tighter workspaces.
    let (tight_left, tight_right) = split_pane_widths_with_custom(820.0, Some(600.0));
    assert_eq!(tight_right, 440.0);
    assert_eq!(tight_left, 380.0);
}

#[test]
fn split_view_expand_target_width_adapts_to_viewport_display_and_right_edge() {
    // Narrow 860px window expands by default 420px -> 1280px (>= 1100px) on a 1920px display.
    assert_eq!(
        split_view_expand_target_width(860.0, None, Some(1920.0), Some(1840.0)),
        Some(1280.0)
    );

    // Default 1260px window also expands cleanly by 420px -> 1680px when room permits.
    assert_eq!(
        split_view_expand_target_width(1260.0, None, Some(1920.0), Some(1840.0)),
        Some(1680.0)
    );

    // Custom right pane width drives expansion delta when larger/smaller than default.
    assert_eq!(
        split_view_expand_target_width(900.0, Some(520.0), Some(1920.0), Some(1840.0)),
        Some(1420.0)
    );

    // Caps to available right-edge room (`available_right_edge_w - 16.0`) to avoid off-screen overflow.
    assert_eq!(
        split_view_expand_target_width(900.0, None, Some(1920.0), Some(1200.0)),
        Some(1184.0)
    );

    // Already near display cap returns `None`.
    assert_eq!(
        split_view_expand_target_width(1888.0, None, Some(1920.0), Some(1900.0)),
        None
    );

    // Small display (< 1100 px) cannot fit Split View and returns `None`.
    assert_eq!(
        split_view_expand_target_width(860.0, None, Some(1024.0), Some(980.0)),
        None
    );

    // Without display metrics, falls back to desired rounded expansion.
    assert_eq!(
        split_view_expand_target_width(860.0, None, None, None),
        Some(1280.0)
    );
}
