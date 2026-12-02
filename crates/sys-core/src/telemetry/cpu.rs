//! System-wide and per-core CPU telemetry via `NtQuerySystemInformation(SystemProcessorPerformanceInformation)`.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetSystemInfo, GetTickCount64, RelationProcessorCore,
    SYSTEM_INFO, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedRegKey;
use crate::win32::ntapi::{
    SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS, SystemProcessorPerformanceInformation,
    nt_success, ntapi,
};
use crate::win32::strings::{from_wide_null, to_wide_null};

/// Static hardware properties of the host CPU queried once.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuStaticInfo {
    pub model_name: String,
    pub base_speed_mhz: u32,
    pub physical_cores: u32,
    pub logical_processors: u32,
}

/// Live CPU utilization snapshot for the whole system and every logical core.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuTelemetry {
    pub static_info: CpuStaticInfo,
    /// Aggregate CPU utilization across all cores (`0.0..=100.0`).
    pub total_percent: f32,
    /// Active kernel-mode utilization excluding idle time (`0.0..=100.0`).
    pub kernel_percent: f32,
    /// User-mode utilization (`0.0..=100.0`).
    pub user_percent: f32,
    /// DPC (Deferred Procedure Call) utilization (`0.0..=100.0`).
    pub dpc_percent: f32,
    /// Hardware interrupt utilization (`0.0..=100.0`).
    pub interrupt_percent: f32,
    /// Utilization (`0.0..=100.0`) for each logical processor.
    pub per_core_percent: Vec<f32>,
    /// System uptime in seconds (`GetTickCount64`).
    pub uptime_seconds: u64,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
}

/// Stateful CPU collector tracking previous kernel/user/idle ticks per logical core.
pub struct CpuCollector {
    static_info: CpuStaticInfo,
    prev_cores: Vec<SystemProcessorPerformanceInformation>,
}

impl CpuCollector {
    /// Creates a new CPU collector and queries static processor topology & model metadata.
    #[must_use]
    pub fn new() -> Self {
        let static_info = query_cpu_static_info();
        Self {
            static_info,
            prev_cores: Vec::new(),
        }
    }

    /// Returns static processor hardware metadata.
    #[must_use]
    pub fn static_info(&self) -> &CpuStaticInfo {
        &self.static_info
    }

    /// Samples system-wide and per-core CPU utilization.
    ///
    /// On the very first call, baseline counters are recorded and percentages report `0.0`.
    pub fn collect(&mut self) -> Result<CpuTelemetry> {
        let current = query_processor_performance(self.static_info.logical_processors)?;
        let mut per_core_percent = vec![0.0f32; current.len()];

        let mut total_idle = 0u64;
        let mut total_kernel_active = 0u64;
        let mut total_user = 0u64;
        let mut total_dpc = 0u64;
        let mut total_irq = 0u64;

        if self.prev_cores.len() == current.len() {
            for (idx, (cur, prev)) in current.iter().zip(self.prev_cores.iter()).enumerate() {
                let d_idle = (cur.idle_time - prev.idle_time).max(0) as u64;
                // On Windows, `KernelTime` includes `IdleTime`.
                let d_kernel_raw = (cur.kernel_time - prev.kernel_time).max(0) as u64;
                let d_kernel_active = d_kernel_raw.saturating_sub(d_idle);
                let d_user = (cur.user_time - prev.user_time).max(0) as u64;
                let d_dpc = (cur.dpc_time - prev.dpc_time).max(0) as u64;
                let d_irq = (cur.interrupt_time - prev.interrupt_time).max(0) as u64;

                let core_total = d_idle
                    .saturating_add(d_kernel_active)
                    .saturating_add(d_user);
                if core_total > 0 {
                    let active = d_kernel_active.saturating_add(d_user);
                    per_core_percent[idx] =
                        ((active as f64 / core_total as f64) * 100.0).clamp(0.0, 100.0) as f32;
                }

                total_idle = total_idle.saturating_add(d_idle);
                total_kernel_active = total_kernel_active.saturating_add(d_kernel_active);
                total_user = total_user.saturating_add(d_user);
                total_dpc = total_dpc.saturating_add(d_dpc);
                total_irq = total_irq.saturating_add(d_irq);
            }
        }

        self.prev_cores = current;

        let grand_total = total_idle
            .saturating_add(total_kernel_active)
            .saturating_add(total_user);
        let pct = |num: u64| -> f32 {
            if grand_total == 0 {
                0.0
            } else {
                ((num as f64 / grand_total as f64) * 100.0).clamp(0.0, 100.0) as f32
            }
        };

        let (process_count, thread_count, handle_count) = query_system_counts();
        // SAFETY: `GetTickCount64` has no preconditions.
        let uptime_seconds = unsafe { GetTickCount64() } / 1000;

        Ok(CpuTelemetry {
            static_info: self.static_info.clone(),
            total_percent: pct(total_kernel_active.saturating_add(total_user)),
            kernel_percent: pct(total_kernel_active),
            user_percent: pct(total_user),
            dpc_percent: pct(total_dpc),
            interrupt_percent: pct(total_irq),
            per_core_percent,
            uptime_seconds,
            process_count,
            thread_count,
            handle_count,
        })
    }
}

impl Default for CpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn query_processor_performance(
    logical_processors: u32,
) -> Result<Vec<SystemProcessorPerformanceInformation>> {
    let api = ntapi()?;
    let count = logical_processors.max(1) as usize;
    let mut entries = vec![SystemProcessorPerformanceInformation::default(); count];
    let buf_bytes = (entries.len() * size_of::<SystemProcessorPerformanceInformation>()) as u32;
    let mut ret_len = 0u32;

    // SAFETY: `entries` has exact size `buf_bytes` aligned to `SystemProcessorPerformanceInformation`.
    let status = unsafe {
        (api.NtQuerySystemInformation)(
            SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
            entries.as_mut_ptr().cast::<c_void>(),
            buf_bytes,
            &mut ret_len,
        )
    };
    if !nt_success(status) {
        return Err(SysError::from_ntstatus(
            status,
            "NtQuerySystemInformation(SystemProcessorPerformanceInformation)",
        ));
    }

    let returned = (ret_len as usize) / size_of::<SystemProcessorPerformanceInformation>();
    if returned > 0 && returned < entries.len() {
        entries.truncate(returned);
    }
    Ok(entries)
}

fn query_system_counts() -> (u32, u32, u32) {
    let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: `pi.cb` is initialized to the struct size.
    if unsafe { GetPerformanceInfo(&mut pi, pi.cb) } != 0 {
        (pi.ProcessCount, pi.ThreadCount, pi.HandleCount)
    } else {
        (0, 0, 0)
    }
}

fn query_cpu_static_info() -> CpuStaticInfo {
    let mut sys_info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `sys_info` is valid output storage.
    unsafe {
        GetSystemInfo(&mut sys_info);
    }
    let logical_processors = sys_info.dwNumberOfProcessors.max(1);
    let physical_cores = query_physical_core_count().unwrap_or(logical_processors);
    let (model_name, base_speed_mhz) = query_cpu_registry_info();

    CpuStaticInfo {
        model_name,
        base_speed_mhz,
        physical_cores,
        logical_processors,
    }
}

fn query_physical_core_count() -> Option<u32> {
    let mut buf_len = 0u32;
    // SAFETY: First call queries required buffer size.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut buf_len)
    };
    if ok != 0 || buf_len == 0 {
        return None;
    }
    // SAFETY: Checks thread-local Win32 error.
    let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    if err != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }

    let mut buf = vec![0u8; buf_len as usize];
    // SAFETY: `buf` has exact size `buf_len`.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buf.as_mut_ptr()
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            &mut buf_len,
        )
    };
    if ok == 0 {
        return None;
    }

    let mut cores = 0u32;
    let mut offset = 0usize;
    let total = (buf_len as usize).min(buf.len());
    while offset + 8 <= total {
        // SAFETY: First 8 bytes of `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` are `(Relationship: i32, Size: u32)`.
        let rec_size = unsafe {
            std::ptr::read_unaligned(buf.as_ptr().add(offset + 4).cast::<u32>()) as usize
        };
        if rec_size == 0 || offset + rec_size > total {
            break;
        }
        cores += 1;
        offset += rec_size;
    }
    (cores > 0).then_some(cores)
}

fn query_cpu_registry_info() -> (String, u32) {
    let subkey = to_wide_null(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let mut raw_key = null_mut();
    // SAFETY: Opens well-known read-only hardware description key.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &mut raw_key,
        )
    };
    if status != 0 {
        return ("Unknown CPU".to_string(), 0);
    }
    let Some(key) = OwnedRegKey::new(raw_key) else {
        return ("Unknown CPU".to_string(), 0);
    };

    // Read ProcessorNameString.
    let name = {
        let val_name = to_wide_null("ProcessorNameString");
        let mut reg_type = 0u32;
        let mut buf = vec![0u16; 256];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `bytes` writable bytes.
        let rc = unsafe {
            RegQueryValueExW(
                key.raw(),
                val_name.as_ptr(),
                null(),
                &mut reg_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut bytes,
            )
        };
        if rc == 0 && reg_type == REG_SZ {
            let count = (bytes as usize) / 2;
            from_wide_null(&buf[..count.min(buf.len())])
                .trim()
                .to_string()
        } else {
            "Unknown CPU".to_string()
        }
    };

    // Read ~MHz.
    let mhz = {
        let val_name = to_wide_null("~MHz");
        let mut reg_type = 0u32;
        let mut val = 0u32;
        let mut bytes = size_of::<u32>() as u32;
        // SAFETY: `val` is a 4-byte DWORD output.
        let rc = unsafe {
            RegQueryValueExW(
                key.raw(),
                val_name.as_ptr(),
                null(),
                &mut reg_type,
                (&mut val as *mut u32).cast::<u8>(),
                &mut bytes,
            )
        };
        if rc == 0 && reg_type == REG_DWORD {
            val
        } else {
            0
        }
    };

    (name, mhz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn collects_static_info_and_per_core_cpu_usage() {
        let mut collector = CpuCollector::new();
        let info = collector.static_info().clone();
        assert!(!info.model_name.is_empty());
        assert!(info.logical_processors >= 1);
        assert!(info.physical_cores >= 1);
        assert!(info.physical_cores <= info.logical_processors);

        let t1 = collector.collect().expect("first CPU tick");
        assert_eq!(t1.per_core_percent.len(), info.logical_processors as usize);
        assert!(t1.uptime_seconds > 0);
        assert!(t1.process_count > 5);

        thread::sleep(Duration::from_millis(80));
        let t2 = collector.collect().expect("second CPU tick");
        assert!((0.0..=100.0).contains(&t2.total_percent));
        for &c in &t2.per_core_percent {
            assert!((0.0..=100.0).contains(&c));
        }
    }
}
