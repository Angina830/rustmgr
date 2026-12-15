//! Single-syscall process collector via `NtQuerySystemInformation(SystemProcessInformation)`.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustc_hash::{FxHashMap, FxHashSet};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows_sys::core::BOOL;

use crate::error::{Result, STATUS_INFO_LENGTH_MISMATCH, SysError};
use crate::process::metadata::ProcessMetadataCache;
use crate::process::types::{ProcessCategory, ProcessInfo, ProcessKey, ProcessStatus};
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    PROCESS_POWER_THROTTLING_STATE_CLASS, SYSTEM_PROCESS_INFORMATION_CLASS,
    SystemProcessInformation, SystemThreadInformation, nt_success, ntapi,
};
use crate::win32::strings::from_unicode_string;

/// Thread state 5 (`Waiting`) in Windows kernel `KTHREAD_STATE`.
const THREAD_STATE_WAITING: u32 = 5;
/// Wait reason 5 (`Suspended`) in Windows kernel `KWAIT_REASON`.
const WAIT_REASON_SUSPENDED: u32 = 5;
/// Refresh one group of cached EcoQoS states at most once per second. Fast CPU
/// and I/O sampling must not multiply OpenProcess calls for this slow-changing flag.
const ECO_REFRESH_STRIDE: u64 = 4;
const ECO_BATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Determines whether `pid` should re-query EcoQoS on `tick`.
///
/// Shifts `pid` right by 2 bits because Windows kernel PIDs are handle-table indices
/// always divisible by 4 (`pid % 4 == 0`); without the shift, `(pid + tick) % 4` would
/// collapse to `tick % 4` and refresh 100% of processes in a single burst every 4th tick.
#[inline]
const fn should_refresh_eco(pid: u32, tick: u64) -> bool {
    ((pid as u64 >> 2).wrapping_add(tick)).is_multiple_of(ECO_REFRESH_STRIDE)
}

#[derive(Debug, Clone, Copy)]
struct PrevProcessSample {
    cpu_time_100ns: u64,
    cycle_time: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

/// Stateful process collector maintaining delta counters across polling ticks.
pub struct ProcessCollector {
    buffer: Vec<u8>,
    logical_cpu_count: u32,
    prev_instant: Option<Instant>,
    prev_samples: FxHashMap<ProcessKey, PrevProcessSample>,
    eco_cache: FxHashMap<ProcessKey, bool>,
    name_intern: FxHashMap<Box<str>, Arc<str>>,
    eco_batch: u64,
    last_eco_batch: Option<Instant>,
    metadata_cache: ProcessMetadataCache,
    system_root_lower: String,
}

impl ProcessCollector {
    /// Creates a new process collector with reusable kernel query buffer and async metadata cache.
    #[must_use]
    pub fn new() -> Self {
        let logical_cpu_count = query_logical_cpu_count().max(1);
        let system_root_lower = std::env::var("SystemRoot")
            .unwrap_or_else(|_| r"C:\Windows".to_string())
            .to_ascii_lowercase();

        Self {
            buffer: vec![0u8; 512 * 1024],
            logical_cpu_count,
            prev_instant: None,
            prev_samples: FxHashMap::default(),
            eco_cache: FxHashMap::default(),
            name_intern: FxHashMap::default(),
            eco_batch: 0,
            last_eco_batch: None,
            metadata_cache: ProcessMetadataCache::new(),
            system_root_lower,
        }
    }

    /// Forces the next [`Self::collect`] tick to re-query EcoQoS state for all processes
    /// (called on explicit `refresh_now()` after user actions like toggling Efficiency Mode).
    pub fn invalidate_eco_cache(&mut self) {
        self.eco_cache.clear();
        self.last_eco_batch = None;
    }

    fn due_eco_batch(&mut self, now: Instant) -> Option<u64> {
        // The first sample (including after a manual refresh) reads all cache misses.
        let last = self.last_eco_batch.get_or_insert(now);
        if now.duration_since(*last) < ECO_BATCH_INTERVAL {
            return None;
        }
        *last = now;
        let batch = self.eco_batch;
        self.eco_batch = batch.wrapping_add(1);
        Some(batch)
    }

    /// Releases the NTAPI query buffer, clears interned process names, and trims metadata
    /// caches when the application enters an idle or minimized state.
    pub fn shrink_for_idle(&mut self) {
        self.buffer = Vec::new();
        self.name_intern.clear();
        self.name_intern.shrink_to_fit();
        self.metadata_cache.trim_caches();
    }

    fn intern_name(&mut self, name: &str) -> Arc<str> {
        if let Some(existing) = self.name_intern.get(name) {
            return Arc::clone(existing);
        }
        let arc: Arc<str> = Arc::from(name);
        self.name_intern.insert(name.into(), Arc::clone(&arc));
        arc
    }

    /// Accesses the backing asynchronous metadata cache.
    #[must_use]
    pub fn metadata_cache(&self) -> &ProcessMetadataCache {
        &self.metadata_cache
    }

    /// Collects a full snapshot of all running Windows processes in a single NTAPI syscall.
    pub fn collect(&mut self) -> Result<Vec<ProcessInfo>> {
        let used_len = query_system_process_buffer(&mut self.buffer)?;
        let now = Instant::now();
        let elapsed_secs = self
            .prev_instant
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);
        let elapsed_100ns = elapsed_secs * 10_000_000.0;

        let visible_window_pids = collect_visible_window_pids();
        let eco_batch = self.due_eco_batch(now);

        let mut processes = Vec::with_capacity(self.prev_samples.len().max(128));
        let mut cycle_deltas: Vec<u64> = Vec::with_capacity(self.prev_samples.len().max(128));
        let mut total_all_cycles: u128 = 0;
        let mut next_samples = FxHashMap::with_capacity_and_hasher(
            self.prev_samples.len().max(128),
            Default::default(),
        );
        let mut next_eco =
            FxHashMap::with_capacity_and_hasher(self.eco_cache.len().max(128), Default::default());
        let mut active_keys = FxHashSet::with_capacity_and_hasher(
            self.prev_samples.len().max(128),
            Default::default(),
        );

        let mut offset = 0usize;
        while offset + size_of::<SystemProcessInformation>() <= used_len {
            // SAFETY: Bounds verified above; `read_unaligned` handles any kernel buffer alignment.
            let spi = unsafe {
                std::ptr::read_unaligned(
                    self.buffer
                        .as_ptr()
                        .add(offset)
                        .cast::<SystemProcessInformation>(),
                )
            };

            let pid = spi.unique_process_id as u32;
            let parent_pid = spi.inherited_from_unique_process_id as u32;
            let name: Arc<str> = if pid == 0 {
                self.intern_name("System Idle Process")
            } else {
                // SAFETY: `spi.image_name.buffer` points inside `self.buffer` returned by the kernel.
                let raw = unsafe { from_unicode_string(&spi.image_name) };
                if raw.is_empty() {
                    Arc::from(format!("PID {pid}"))
                } else {
                    self.intern_name(&raw)
                }
            };

            let key = ProcessKey {
                pid,
                create_time_100ns: spi.create_time,
            };
            active_keys.insert(key);

            let cpu_time_100ns =
                (spi.kernel_time.max(0) as u64).saturating_add(spi.user_time.max(0) as u64);
            let cycle_time = spi.cycle_time;
            let read_bytes = spi.read_transfer_count.max(0) as u64;
            let write_bytes = spi.write_transfer_count.max(0) as u64;
            let other_bytes = spi.other_transfer_count.max(0) as u64;

            let (cpu_percent, delta_cycles, disk_read_bps, disk_write_bps, disk_other_bps) =
                if elapsed_secs > 0.001 {
                    if let Some(prev) = self.prev_samples.get(&key) {
                        let delta_cpu = cpu_time_100ns.saturating_sub(prev.cpu_time_100ns);
                        let d_cycles = cycle_time.saturating_sub(prev.cycle_time);
                        let denom = elapsed_100ns * f64::from(self.logical_cpu_count);
                        let cpu = if denom > 0.0 {
                            ((delta_cpu as f64 / denom) * 100.0).clamp(0.0, 100.0) as f32
                        } else {
                            0.0
                        };
                        let read_bps = ((read_bytes.saturating_sub(prev.read_bytes)) as f64
                            / elapsed_secs) as u64;
                        let write_bps = ((write_bytes.saturating_sub(prev.write_bytes)) as f64
                            / elapsed_secs) as u64;
                        let other_bps = ((other_bytes.saturating_sub(prev.other_bytes)) as f64
                            / elapsed_secs) as u64;
                        (cpu, d_cycles, read_bps, write_bps, other_bps)
                    } else {
                        (0.0, 0, 0, 0, 0)
                    }
                } else {
                    (0.0, 0, 0, 0, 0)
                };

            total_all_cycles = total_all_cycles.saturating_add(u128::from(delta_cycles));
            cycle_deltas.push(delta_cycles);

            next_samples.insert(
                key,
                PrevProcessSample {
                    cpu_time_100ns,
                    cycle_time,
                    read_bytes,
                    write_bytes,
                    other_bytes,
                },
            );

            // Detect Suspended state directly from embedded `SystemThreadInformation` entries.
            let is_suspended =
                detect_all_threads_suspended(&self.buffer, offset, used_len, spi.number_of_threads);
            let status = if is_suspended {
                if let Some(&prev_eco) = self.eco_cache.get(&key) {
                    next_eco.insert(key, prev_eco);
                }
                ProcessStatus::Suspended
            } else if pid > 4 {
                let is_eco = match self.eco_cache.get(&key) {
                    Some(&cached)
                        if !eco_batch.is_some_and(|batch| should_refresh_eco(pid, batch)) =>
                    {
                        cached
                    }
                    _ => is_efficiency_mode_enabled(pid),
                };
                next_eco.insert(key, is_eco);
                if is_eco {
                    ProcessStatus::EfficiencyMode
                } else {
                    ProcessStatus::Running
                }
            } else {
                ProcessStatus::Running
            };

            let (metadata, username, is_elevated) =
                self.metadata_cache.get_or_enqueue_with_identity(key);
            let has_visible_window = visible_window_pids.contains(&pid);
            let category = classify_process(
                pid,
                &name,
                has_visible_window,
                metadata.as_deref().and_then(|m| m.exe_path.as_deref()),
                &self.system_root_lower,
            );

            let memory_private_bytes = if spi.working_set_private_size > 0 {
                spi.working_set_private_size as u64
            } else {
                spi.private_page_count as u64
            };

            processes.push(ProcessInfo {
                pid,
                parent_pid,
                create_time_100ns: spi.create_time,
                session_id: spi.session_id,
                name,
                cpu_percent,
                cpu_time_100ns,
                memory_private_bytes,
                memory_working_set_bytes: spi.working_set_size as u64,
                memory_peak_working_set_bytes: spi.peak_working_set_size as u64,
                memory_commit_bytes: spi.pagefile_usage as u64,
                page_fault_count: spi.page_fault_count,
                disk_read_bytes_per_sec: disk_read_bps,
                disk_write_bytes_per_sec: disk_write_bps,
                disk_other_bytes_per_sec: disk_other_bps,
                total_read_bytes: read_bytes,
                total_write_bytes: write_bytes,
                handle_count: spi.handle_count,
                thread_count: spi.number_of_threads,
                base_priority: spi.base_priority,
                status,
                has_visible_window,
                category,
                username,
                is_elevated,
                metadata,
            });

            if spi.next_entry_offset == 0 {
                break;
            }
            let next_offset = offset.saturating_add(spi.next_entry_offset as usize);
            if next_offset <= offset || next_offset >= used_len {
                break;
            }
            offset = next_offset;
        }

        // Prefer RDTSC `cycle_time` ratios (matching Windows 10/11 Task Manager & System Informer)
        // whenever total cycles are non-zero (works from 0% idle all the way to 100% pegged load).
        if elapsed_secs > 0.001 && total_all_cycles > 0 {
            let denom = total_all_cycles as f64;
            for (proc, &d_cycles) in processes.iter_mut().zip(cycle_deltas.iter()) {
                proc.cpu_percent = ((d_cycles as f64 / denom) * 100.0).clamp(0.0, 100.0) as f32;
            }
        }

        self.prev_instant = Some(now);
        self.prev_samples = next_samples;
        self.eco_cache = next_eco;
        self.metadata_cache.retain_active_keys(&active_keys);

        if self.name_intern.len() > 512 {
            self.name_intern.retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        if self.buffer.capacity() > 2 * 1024 * 1024 && used_len < 512 * 1024 {
            self.buffer = vec![0u8; 512 * 1024];
        }

        Ok(processes)
    }
}

/// Reconciles per-process cycle-based CPU percentages with system-wide `% Processor Utility`
/// so Turbo Boost / P-state frequency scaling matches Windows Task Manager and active processes
/// sum consistently with the CPU header readout.
pub fn reconcile_process_cpu_with_system(processes: &mut [ProcessInfo], system_cpu_percent: f32) {
    if !system_cpu_percent.is_finite() {
        return;
    }
    let sys_cpu = system_cpu_percent.clamp(0.0, 100.0);
    let raw_active_sum: f64 = processes
        .iter()
        .filter(|p| p.pid != 0)
        .map(|p| f64::from(p.cpu_percent))
        .sum();

    if raw_active_sum > 0.05 && sys_cpu > 0.05 {
        let scale = (f64::from(sys_cpu) / raw_active_sum).clamp(0.4, 2.5);
        for proc in processes.iter_mut() {
            if proc.pid == 0 {
                proc.cpu_percent = (100.0 - sys_cpu).clamp(0.0, 100.0);
            } else {
                proc.cpu_percent = (f64::from(proc.cpu_percent) * scale).clamp(0.0, 100.0) as f32;
            }
        }
    } else {
        for proc in processes.iter_mut() {
            if proc.pid == 0 {
                proc.cpu_percent = (100.0 - sys_cpu).clamp(0.0, 100.0);
            }
        }
    }
}

impl Default for ProcessCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Lightweight snapshot of `(pid, parent_pid, create_time_100ns)` without spawning
/// a metadata cache or querying EcoQoS/windows. Used by [`crate::process::kill_process_tree`].
pub(crate) fn collect_pid_relations() -> Result<Vec<(u32, u32, i64)>> {
    let mut buffer = vec![0u8; 512 * 1024];
    let used_len = query_system_process_buffer(&mut buffer)?;
    let mut out = Vec::with_capacity(256);
    let mut offset = 0usize;
    while offset + size_of::<SystemProcessInformation>() <= used_len {
        // SAFETY: Bounds verified above.
        let spi = unsafe {
            std::ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(offset)
                    .cast::<SystemProcessInformation>(),
            )
        };
        out.push((
            spi.unique_process_id as u32,
            spi.inherited_from_unique_process_id as u32,
            spi.create_time,
        ));
        if spi.next_entry_offset == 0 {
            break;
        }
        let next = offset.saturating_add(spi.next_entry_offset as usize);
        if next <= offset || next >= used_len {
            break;
        }
        offset = next;
    }
    Ok(out)
}

/// Queries raw `SystemProcessInformation` into a growable caller-owned buffer.
/// Returns the number of valid bytes written by the kernel.
pub(crate) fn query_system_process_buffer(buffer: &mut Vec<u8>) -> Result<usize> {
    let api = ntapi()?;
    if buffer.len() < 256 * 1024 {
        buffer.resize(256 * 1024, 0);
    }

    for _ in 0..8 {
        let mut return_len = 0u32;
        // SAFETY: `buffer` is valid writable memory of `buffer.len()` bytes.
        let status = unsafe {
            (api.NtQuerySystemInformation)(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len() as u32,
                &mut return_len,
            )
        };
        if nt_success(status) {
            let valid = if return_len > 0 && (return_len as usize) <= buffer.len() {
                return_len as usize
            } else {
                buffer.len()
            };
            return Ok(valid);
        }
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let new_len = (return_len as usize)
                .saturating_add(128 * 1024)
                .max(buffer.len().saturating_mul(2))
                .min(64 * 1024 * 1024);
            buffer.resize(new_len, 0);
            continue;
        }
        return Err(SysError::from_ntstatus(
            status,
            "NtQuerySystemInformation(SystemProcessInformation)",
        ));
    }

    Err(SysError::NtStatus {
        status: STATUS_INFO_LENGTH_MISMATCH,
        context: "SystemProcessInformation buffer kept growing after 8 attempts".to_string(),
    })
}

fn detect_all_threads_suspended(
    buffer: &[u8],
    entry_offset: usize,
    used_len: usize,
    thread_count: u32,
) -> bool {
    if thread_count == 0 {
        return false;
    }
    let threads_start = entry_offset + size_of::<SystemProcessInformation>();
    let thread_stride = size_of::<SystemThreadInformation>();
    let needed =
        threads_start.saturating_add((thread_count as usize).saturating_mul(thread_stride));
    if needed > used_len {
        return false;
    }

    for i in 0..(thread_count as usize) {
        let ptr_offset = threads_start + i * thread_stride;
        // SAFETY: Bounds checked via `needed <= used_len`.
        let ti = unsafe {
            std::ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(ptr_offset)
                    .cast::<SystemThreadInformation>(),
            )
        };
        if ti.thread_state != THREAD_STATE_WAITING || ti.wait_reason != WAIT_REASON_SUSPENDED {
            return false;
        }
    }
    true
}

/// Checks whether EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`) is active on `pid`.
///
/// Uses `NtQueryInformationProcess(ProcessPowerThrottlingState = 77)` because Win32
/// `GetProcessInformation` does not accept `ProcessPowerThrottling`.
pub(crate) fn is_efficiency_mode_enabled(pid: u32) -> bool {
    let Ok(api) = ntapi() else {
        return false;
    };
    // SAFETY: Read-only limited query handle.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Some(handle) = OwnedHandle::new(raw) else {
        return false;
    };

    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };
    let mut ret_len = 0u32;
    // SAFETY: `state` matches `ProcessPowerThrottlingState` expected layout and size.
    let status = unsafe {
        (api.NtQueryInformationProcess)(
            handle.raw(),
            PROCESS_POWER_THROTTLING_STATE_CLASS,
            (&mut state as *mut PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            &mut ret_len,
        )
    };
    nt_success(status)
        && (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
        && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
}

fn query_logical_cpu_count() -> u32 {
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is valid writable storage.
    unsafe {
        GetSystemInfo(&mut info);
    }
    info.dwNumberOfProcessors.max(1)
}

fn collect_visible_window_pids() -> FxHashSet<u32> {
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is a valid `&mut FxHashSet<u32>` passed by `collect_visible_window_pids`.
        let set = unsafe { &mut *(lparam as *mut FxHashSet<u32>) };
        // CRITICAL: Never call `GetWindowTextW` / `GetWindowTextLengthW` on foreign windows
        // because they synchronously `SendMessage(WM_GETTEXT*)` and deadlock if the target
        // process is hung or suspended! `IsWindowVisible`, `GetWindow`, `GetWindowLongW`,
        // `GetWindowRect`, `DwmGetWindowAttribute`, and `GetWindowThreadProcessId` read
        // kernel / DWM state without sending window messages to the target UI thread.
        // SAFETY: `hwnd` is supplied by Windows `EnumWindows`.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        if visible {
            // SAFETY: Non-blocking win32k window state reads.
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
            let is_tool = (ex_style & WS_EX_TOOLWINDOW) != 0;
            let is_app = (ex_style & WS_EX_APPWINDOW) != 0;
            if is_app || (owner.is_null() && !is_tool) {
                // Exclude DWM-cloaked UWP/shell windows (e.g. suspended ScreenSketch,
                // hidden TextInputHost, background ApplicationFrameHost) so they don't
                // falsely inflate the Apps section.
                let mut cloaked = 0u32;
                // SAFETY: `cloaked` is a valid 4-byte `u32` output buffer for `DWMWA_CLOAKED`.
                let hr = unsafe {
                    DwmGetWindowAttribute(
                        hwnd,
                        DWMWA_CLOAKED as u32,
                        (&mut cloaked as *mut u32).cast::<c_void>(),
                        size_of::<u32>() as u32,
                    )
                };
                if hr >= 0 && cloaked != 0 {
                    return 1;
                }

                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                // SAFETY: `rect` is valid writable storage.
                if unsafe { GetWindowRect(hwnd, &mut rect) } != 0
                    && (rect.right <= rect.left || rect.bottom <= rect.top)
                {
                    return 1;
                }

                let mut pid = 0u32;
                // SAFETY: `pid` is valid output storage.
                unsafe {
                    GetWindowThreadProcessId(hwnd, &mut pid);
                }
                if pid != 0 {
                    set.insert(pid);
                }
            }
        }
        1
    }

    let mut pids = FxHashSet::default();
    let ptr = (&mut pids as *mut FxHashSet<u32>) as LPARAM;
    // SAFETY: Callback only mutates `pids` synchronously during `EnumWindows`.
    unsafe {
        EnumWindows(Some(enum_cb), ptr);
    }
    pids
}

fn classify_process(
    pid: u32,
    name: &str,
    has_visible_window: bool,
    exe_path: Option<&std::path::Path>,
    system_root_lower: &str,
) -> ProcessCategory {
    if has_visible_window {
        return ProcessCategory::App;
    }
    if pid <= 4 {
        return ProcessCategory::Windows;
    }
    if let Some(path) = exe_path {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with(system_root_lower) {
            return ProcessCategory::Windows;
        }
    }
    let lower_name = name.to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "system"
            | "system idle process"
            | "registry"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "dwm.exe"
            | "winlogon.exe"
            | "memory compression"
            | "fontdrvhost.exe"
            | "sihost.exe"
            | "ctfmon.exe"
    ) {
        return ProcessCategory::Windows;
    }
    ProcessCategory::Background
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn collects_live_processes_including_self_with_valid_fields() {
        let mut collector = ProcessCollector::new();
        let snap1 = collector
            .collect()
            .expect("first process snapshot must succeed");
        assert!(
            snap1.len() > 10,
            "expected >10 live processes, got {}",
            snap1.len()
        );

        let my_pid = std::process::id();
        let me = snap1
            .iter()
            .find(|p| p.pid == my_pid)
            .expect("current test process must appear in snapshot");
        assert!(me.thread_count >= 1);
        assert!(me.memory_working_set_bytes > 0);
        assert!(me.create_time_100ns > 0);
        assert_eq!(me.status, ProcessStatus::Running);

        // Second tick validates delta CPU & I/O computation doesn't panic or exceed [0, 100].
        thread::sleep(Duration::from_millis(80));
        let snap2 = collector
            .collect()
            .expect("second process snapshot must succeed");
        for proc in &snap2 {
            assert!(
                (0.0..=100.0).contains(&proc.cpu_percent),
                "out-of-range CPU% {} for {}",
                proc.cpu_percent,
                proc.name
            );
        }
    }

    #[test]
    fn fast_polling_limits_cached_eco_queries_but_manual_refresh_bypasses_cache() {
        let mut collector = ProcessCollector::new();
        let start = Instant::now();
        let batches: Vec<_> = (0..=16)
            .filter_map(|i| collector.due_eco_batch(start + Duration::from_millis(i * 250)))
            .collect();
        assert_eq!(batches, [0, 1, 2, 3]);
        // A long pause must not queue a burst of catch-up batches.
        let resumed = start + Duration::from_secs(60);
        assert_eq!(collector.due_eco_batch(resumed), Some(4));
        assert_eq!(collector.due_eco_batch(resumed), None);
        collector.eco_cache.insert(
            ProcessKey {
                pid: 8,
                create_time_100ns: 1,
            },
            true,
        );
        collector.invalidate_eco_cache();
        assert!(collector.eco_cache.is_empty());
        assert_eq!(collector.due_eco_batch(resumed + ECO_BATCH_INTERVAL), None);
    }

    #[test]
    fn eco_refresh_staggers_evenly_across_windows_pid_alignment() {
        // Windows kernel PIDs are always multiples of 4 (4, 8, 12, ...).
        let pids: Vec<u32> = (1..=400).map(|i| i * 4).collect();
        for tick in 0..ECO_REFRESH_STRIDE {
            let refreshed = pids
                .iter()
                .filter(|&&pid| should_refresh_eco(pid, tick))
                .count();
            assert_eq!(
                refreshed, 100,
                "tick {tick} must refresh exactly 1/4 of multiple-of-4 Windows PIDs"
            );
        }
        // Every PID refreshes exactly once per ECO_REFRESH_STRIDE ticks.
        for &pid in &pids {
            let hits = (0..ECO_REFRESH_STRIDE)
                .filter(|&tick| should_refresh_eco(pid, tick))
                .count();
            assert_eq!(hits, 1, "pid {pid} must refresh once per stride cycle");
        }
    }

    #[test]
    fn process_collector_interns_matching_names_and_shrinks_for_idle() {
        let mut collector = ProcessCollector::new();
        let a = collector.intern_name("svchost.exe");
        let b = collector.intern_name("svchost.exe");
        assert!(Arc::ptr_eq(&a, &b));

        let procs = collector.collect().expect("live collect must succeed");
        let mut by_name: FxHashMap<&str, &Arc<str>> = FxHashMap::default();
        let mut verified_duplicate = false;
        for p in &procs {
            if let Some(&first) = by_name.get(p.name.as_ref()) {
                assert!(
                    Arc::ptr_eq(first, &p.name),
                    "processes sharing exe name '{}' must share the same Arc<str>",
                    p.name
                );
                verified_duplicate = true;
            } else {
                by_name.insert(p.name.as_ref(), &p.name);
            }
        }
        assert!(
            verified_duplicate,
            "expected at least one duplicate exe name (e.g. svchost.exe) on live Windows"
        );

        collector.shrink_for_idle();
        assert_eq!(collector.buffer.capacity(), 0);
        assert!(collector.name_intern.is_empty());

        // Subsequent collect transparently reallocates buffer and repopulates interner.
        let procs_after = collector
            .collect()
            .expect("collect after shrink_for_idle must succeed");
        assert!(procs_after.len() > 10);
    }
}
