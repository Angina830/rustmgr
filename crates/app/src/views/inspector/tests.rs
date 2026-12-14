use sys_core::inspector::{HandleInfo, MemoryRegionInfo, MemoryRegionState, MemoryRegionType};

use crate::app::{HandleTypeFilter, MemoryRegionFilter};

use super::handles::matches_handle_filter;
use super::memory::matches_memory_filter;
use super::*;

#[test]
fn inspector_width_scales_cleanly_across_window_sizes() {
    assert!((inspector_target_width(680.0) - 336.0).abs() < 0.01);
    assert!((inspector_target_width(900.0) - 378.0).abs() < 0.01);
    assert!((inspector_target_width(1030.0) - 424.0).abs() < 0.01);
    assert!((inspector_target_width(1920.0) - 424.0).abs() < 0.01);
}

#[test]
fn handle_type_filter_partitions_object_types_cleanly() {
    let mk = |ty: &str| HandleInfo {
        handle_value: 0x10,
        object_type_index: 1,
        object_type: ty.to_string(),
        granted_access: 0,
        name: None,
        timed_out: false,
    };
    assert!(matches_handle_filter(&mk("File"), HandleTypeFilter::All));
    assert!(matches_handle_filter(&mk("File"), HandleTypeFilter::File));
    assert!(!matches_handle_filter(&mk("File"), HandleTypeFilter::Key));
    assert!(matches_handle_filter(&mk("Key"), HandleTypeFilter::Key));
    assert!(matches_handle_filter(&mk("Mutant"), HandleTypeFilter::Sync));
    assert!(matches_handle_filter(&mk("Event"), HandleTypeFilter::Sync));
    assert!(matches_handle_filter(
        &mk("ALPC Port"),
        HandleTypeFilter::Other
    ));
    assert!(!matches_handle_filter(&mk("File"), HandleTypeFilter::Other));
}

#[test]
fn memory_region_filter_partitions_types_and_alerts() {
    let mk = |ty: MemoryRegionType, is_rwx: bool, is_unbacked_exec: bool| MemoryRegionInfo {
        base_address: 0x0000_7FF6_0000_0000,
        allocation_base: 0x0000_7FF6_0000_0000,
        size: 4096,
        state: MemoryRegionState::Commit,
        region_type: ty,
        protect: 0x20,
        protect_label: if is_rwx { "RWX" } else { "RX" }.to_string(),
        is_rwx,
        is_unbacked_exec,
        mapped_file: None,
    };

    let img = mk(MemoryRegionType::Image, false, false);
    let priv_rw = mk(MemoryRegionType::Private, false, false);
    let priv_rwx = mk(MemoryRegionType::Private, true, true);
    let mapped_rx = mk(MemoryRegionType::Mapped, false, true);

    assert!(matches_memory_filter(&img, MemoryRegionFilter::All));
    assert!(matches_memory_filter(&img, MemoryRegionFilter::Image));
    assert!(!matches_memory_filter(&img, MemoryRegionFilter::Alerts));
    assert!(!matches_memory_filter(&img, MemoryRegionFilter::Private));

    assert!(matches_memory_filter(&priv_rw, MemoryRegionFilter::Private));
    assert!(!matches_memory_filter(&priv_rw, MemoryRegionFilter::Alerts));

    assert!(matches_memory_filter(&priv_rwx, MemoryRegionFilter::Alerts));
    assert!(matches_memory_filter(
        &priv_rwx,
        MemoryRegionFilter::Private
    ));

    assert!(matches_memory_filter(
        &mapped_rx,
        MemoryRegionFilter::Alerts
    ));
    assert!(matches_memory_filter(
        &mapped_rx,
        MemoryRegionFilter::Mapped
    ));
}
