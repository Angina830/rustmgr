//! Network interface throughput telemetry via `GetIfTable2` (64-bit octet counters).

use std::ptr::null_mut;
use std::time::Instant;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::{IfOperStatusUp, MediaConnectStateConnected};

use crate::error::{Result, SysError};
use crate::win32::strings::from_wide_null;

/// Per-adapter live network throughput & link status.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetworkInterfaceTelemetry {
    pub interface_luid: u64,
    pub alias: String,
    pub description: String,
    pub link_speed_bps: u64,
    pub is_up: bool,
    pub recv_bytes_per_sec: u64,
    pub sent_bytes_per_sec: u64,
    pub total_recv_bytes: u64,
    pub total_sent_bytes: u64,
}

/// Aggregate + per-interface network telemetry snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetworkTelemetry {
    pub total_recv_bytes_per_sec: u64,
    pub total_sent_bytes_per_sec: u64,
    pub interfaces: Vec<NetworkInterfaceTelemetry>,
}

/// Stateful network throughput collector computing delta bytes/sec from 64-bit `GetIfTable2` counters.
pub struct NetworkCollector {
    prev_instant: Option<Instant>,
    prev_octets: FxHashMap<u64, (u64, u64)>,
}

impl NetworkCollector {
    /// Creates a new network collector.
    #[must_use]
    pub fn new() -> Self {
        Self {
            prev_instant: None,
            prev_octets: FxHashMap::default(),
        }
    }

    /// Queries all hardware/active network interfaces and computes send/receive bytes/sec.
    pub fn collect(&mut self) -> Result<NetworkTelemetry> {
        let mut table_ptr: *mut MIB_IF_TABLE2 = null_mut();
        // SAFETY: `GetIfTable2` allocates a MIB table freed via `FreeMibTable` below.
        let rc = unsafe { GetIfTable2(&mut table_ptr) };
        if rc != NO_ERROR || table_ptr.is_null() {
            return Err(SysError::from_win32(rc, "GetIfTable2"));
        }

        // Guard ensures `FreeMibTable` runs even on early return.
        struct MibGuard(*mut MIB_IF_TABLE2);
        impl Drop for MibGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: Allocated by `GetIfTable2`.
                    unsafe {
                        FreeMibTable(self.0.cast());
                    }
                }
            }
        }
        let _guard = MibGuard(table_ptr);

        let now = Instant::now();
        let elapsed_secs = self
            .prev_instant
            .map(|p| now.duration_since(p).as_secs_f64())
            .unwrap_or(0.0);

        // SAFETY: `table_ptr` is non-null and valid for `NumEntries` `MIB_IF_ROW2` elements.
        let num_entries = unsafe { (*table_ptr).NumEntries } as usize;
        // SAFETY: Flexible array member starts at `Table`.
        let rows: &[MIB_IF_ROW2] =
            unsafe { std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), num_entries) };

        let mut next_octets = FxHashMap::default();
        let mut interfaces = Vec::new();
        let mut total_recv_bps = 0u64;
        let mut total_sent_bps = 0u64;

        for row in rows {
            // Skip software loopback & internal filter miniports so totals are not double-counted.
            if row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            // Bit 1 of `InterfaceAndOperStatusFlags._bitfield` is `FilterInterface`.
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let is_filter = (flags & 0x02) != 0;
            let is_hardware = (flags & 0x01) != 0;
            if is_filter {
                continue;
            }

            let is_up = row.OperStatus == IfOperStatusUp
                && row.MediaConnectState == MediaConnectStateConnected;
            // Include hardware adapters and any currently up virtual/VPN adapters.
            if !is_hardware && !is_up {
                continue;
            }

            // SAFETY: `Value` field of `NET_LUID_LH` union holds the full 64-bit LUID.
            let luid = unsafe { row.InterfaceLuid.Value };
            let in_bytes = row.InOctets;
            let out_bytes = row.OutOctets;

            let (recv_bps, sent_bps) = if elapsed_secs > 0.001 {
                if let Some(&(prev_in, prev_out)) = self.prev_octets.get(&luid) {
                    let r = ((in_bytes.saturating_sub(prev_in)) as f64 / elapsed_secs) as u64;
                    let s = ((out_bytes.saturating_sub(prev_out)) as f64 / elapsed_secs) as u64;
                    (r, s)
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            };

            next_octets.insert(luid, (in_bytes, out_bytes));

            if is_up {
                total_recv_bps = total_recv_bps.saturating_add(recv_bps);
                total_sent_bps = total_sent_bps.saturating_add(sent_bps);
            }

            interfaces.push(NetworkInterfaceTelemetry {
                interface_luid: luid,
                alias: from_wide_null(&row.Alias),
                description: from_wide_null(&row.Description),
                link_speed_bps: row.TransmitLinkSpeed.max(row.ReceiveLinkSpeed),
                is_up,
                recv_bytes_per_sec: recv_bps,
                sent_bytes_per_sec: sent_bps,
                total_recv_bytes: in_bytes,
                total_sent_bytes: out_bytes,
            });
        }

        // Put active interfaces first, then sort by alias.
        interfaces.sort_by(|a, b| b.is_up.cmp(&a.is_up).then_with(|| a.alias.cmp(&b.alias)));

        self.prev_instant = Some(now);
        self.prev_octets = next_octets;

        Ok(NetworkTelemetry {
            total_recv_bytes_per_sec: total_recv_bps,
            total_sent_bytes_per_sec: total_sent_bps,
            interfaces,
        })
    }
}

impl Default for NetworkCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn collects_network_interfaces_without_panicking() {
        let mut collector = NetworkCollector::new();
        let t1 = collector
            .collect()
            .expect("first GetIfTable2 call must succeed");
        thread::sleep(Duration::from_millis(60));
        let t2 = collector
            .collect()
            .expect("second GetIfTable2 call must succeed");
        // Verify ordering invariant: all `is_up == true` adapters precede `is_up == false`.
        let mut seen_down = false;
        for iface in &t2.interfaces {
            if !iface.is_up {
                seen_down = true;
            } else {
                assert!(
                    !seen_down,
                    "up interfaces should be sorted before down interfaces"
                );
            }
        }
        let _ = t1;
    }
}
