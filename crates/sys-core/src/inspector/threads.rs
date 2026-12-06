//! Per-process thread enumeration (TID, CPU%, state, wait reason, Win32 start address
//! resolved to `module+offset`) and thread control actions (`Suspend`, `Resume`, `Terminate`).

use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{
    GetActiveProcessorCount, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME, THREAD_TERMINATE, TerminateThread,
};

use crate::error::{Result, SysError};
use crate::inspector::modules::{ModuleInfo, resolve_address_to_module};
use crate::process::collector::query_system_process_buffer;
use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    SystemProcessInformation, SystemThreadInformation, THREAD_QUERY_SET_WIN32_START_ADDRESS_CLASS,
    nt_success, ntapi,
};

/// Windows kernel `KTHREAD_STATE` classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadState {
    Initialized,
    Ready,
    Running,
    Standby,
    Terminated,
    Waiting,
    Transition,
    DeferredReady,
    GateWait,
    Unknown(u32),
}

impl ThreadState {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Initialized,
            1 => Self::Ready,
            2 => Self::Running,
            3 => Self::Standby,
            4 => Self::Terminated,
            5 => Self::Waiting,
            6 => Self::Transition,
            7 => Self::DeferredReady,
            8 => Self::GateWait,
            other => Self::Unknown(other),
        }
    }
}

/// Windows kernel `KWAIT_REASON` classification (valid when [`ThreadState::Waiting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadWaitReason {
    Executive,
    FreePage,
    PageIn,
    PoolAllocation,
    DelayExecution,
    Suspended,
    UserRequest,
    WrExecutive,
    WrFreePage,
    WrPageIn,
    WrPoolAllocation,
    WrDelayExecution,
    WrSuspended,
    WrUserRequest,
    WrEventPair,
    WrQueue,
    WrLpcReceive,
    WrLpcReply,
    WrVirtualMemory,
    WrPageOut,
    WrRendezvous,
    WrKeyedEvent,
    WrTerminated,
    WrProcessInSwap,
    WrCpuRateControl,
    WrCalloutStack,
    WrKernel,
    WrResource,
    WrPushLock,
    WrMutex,
    WrQuantumEnd,
    WrDispatchInt,
    WrPreempted,
    WrYieldExecution,
    WrFastMutex,
    WrGuardedMutex,
    WrRundown,
    WrAlertByThreadId,
    WrDeferredPreempt,
    Unknown(u32),
}

impl ThreadWaitReason {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Executive,
            1 => Self::FreePage,
            2 => Self::PageIn,
            3 => Self::PoolAllocation,
            4 => Self::DelayExecution,
            5 => Self::Suspended,
            6 => Self::UserRequest,
            7 => Self::WrExecutive,
            8 => Self::WrFreePage,
            9 => Self::WrPageIn,
            10 => Self::WrPoolAllocation,
            11 => Self::WrDelayExecution,
            12 => Self::WrSuspended,
            13 => Self::WrUserRequest,
            14 => Self::WrEventPair,
            15 => Self::WrQueue,
            16 => Self::WrLpcReceive,
            17 => Self::WrLpcReply,
            18 => Self::WrVirtualMemory,
            19 => Self::WrPageOut,
            20 => Self::WrRendezvous,
            21 => Self::WrKeyedEvent,
            22 => Self::WrTerminated,
            23 => Self::WrProcessInSwap,
            24 => Self::WrCpuRateControl,
            25 => Self::WrCalloutStack,
            26 => Self::WrKernel,
            27 => Self::WrResource,
            28 => Self::WrPushLock,
            29 => Self::WrMutex,
            30 => Self::WrQuantumEnd,
            31 => Self::WrDispatchInt,
            32 => Self::WrPreempted,
            33 => Self::WrYieldExecution,
            34 => Self::WrFastMutex,
            35 => Self::WrGuardedMutex,
            36 => Self::WrRundown,
            37 => Self::WrAlertByThreadId,
            38 => Self::WrDeferredPreempt,
            other => Self::Unknown(other),
        }
    }

    /// Short human-readable kernel wait reason label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Executive | Self::WrExecutive => "Executive",
            Self::FreePage | Self::WrFreePage => "FreePage",
            Self::PageIn | Self::WrPageIn => "PageIn",
            Self::PoolAllocation | Self::WrPoolAllocation => "PoolAllocation",
            Self::DelayExecution | Self::WrDelayExecution => "DelayExecution",
            Self::Suspended | Self::WrSuspended => "Suspended",
            Self::UserRequest | Self::WrUserRequest => "UserRequest",
            Self::WrEventPair => "EventPair",
            Self::WrQueue => "Queue",
            Self::WrLpcReceive => "LpcReceive",
            Self::WrLpcReply => "LpcReply",
            Self::WrVirtualMemory => "VirtualMemory",
            Self::WrPageOut => "PageOut",
            Self::WrRendezvous => "Rendezvous",
            Self::WrKeyedEvent => "KeyedEvent",
            Self::WrTerminated => "Terminated",
            Self::WrProcessInSwap => "ProcessInSwap",
            Self::WrCpuRateControl => "CpuRateControl",
            Self::WrCalloutStack => "CalloutStack",
            Self::WrKernel => "Kernel",
            Self::WrResource => "Resource",
            Self::WrPushLock => "PushLock",
            Self::WrMutex => "Mutex",
            Self::WrQuantumEnd => "QuantumEnd",
            Self::WrDispatchInt => "DispatchInt",
            Self::WrPreempted => "Preempted",
            Self::WrYieldExecution => "YieldExecution",
            Self::WrFastMutex => "FastMutex",
            Self::WrGuardedMutex => "GuardedMutex",
            Self::WrRundown => "Rundown",
            Self::WrAlertByThreadId => "AlertByThreadId",
            Self::WrDeferredPreempt => "DeferredPreempt",
            Self::Unknown(_) => "Other",
        }
    }
}

/// Snapshot of a single thread inside an inspected process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadInfo {
    pub tid: u32,
    pub state: ThreadState,
    pub wait_reason: Option<ThreadWaitReason>,
    pub priority: i32,
    pub base_priority: i32,
    pub context_switches: u32,
    pub kernel_time_100ns: u64,
    pub user_time_100ns: u64,
    /// Per-thread CPU usage across logical processors (`0.0..=100.0`) relative to previous sample.
    pub cpu_percent: f32,
    /// Win32 thread start address (or kernel start address fallback if `OpenThread` was denied).
    pub start_address: u64,
    /// Resolved `module.dll+0xOFFSET` label when matching a loaded module range.
    pub start_symbol: Option<String>,
    pub create_time_100ns: i64,
}

impl ThreadInfo {
    /// Returns `true` if this thread is currently suspended.
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        matches!(self.state, ThreadState::Waiting)
            && matches!(
                self.wait_reason,
                Some(ThreadWaitReason::Suspended | ThreadWaitReason::WrSuspended)
            )
    }
}

/// Previous per-thread cumulative CPU time sample used to compute live per-thread CPU% deltas.
#[derive(Debug, Clone)]
pub struct ThreadCpuSample {
    pub pid: u32,
    pub captured_at: Instant,
    /// Maps `(tid, create_time_100ns)` -> cumulative `kernel + user` 100ns ticks.
    pub times_100ns: FxHashMap<(u32, i64), u64>,
}

/// Enumerates all live threads of `pid` from `NtQuerySystemInformation(SystemProcessInformation)`,
/// queries Win32 start addresses via `NtQueryInformationThread` (best-effort), resolves start
/// addresses to `module+offset` when `modules` is provided, and computes delta CPU%.
pub fn enumerate_process_threads(
    pid: u32,
    modules: Option<&[ModuleInfo]>,
    prev_sample: Option<&ThreadCpuSample>,
) -> Result<(Vec<ThreadInfo>, ThreadCpuSample)> {
    let mut buffer = vec![0u8; 512 * 1024];
    let used_len = query_system_process_buffer(&mut buffer)?;
    let now = Instant::now();
    let logical_cpus = query_logical_cpu_count().max(1);

    let elapsed_100ns = prev_sample
        .filter(|prev| prev.pid == pid)
        .map(|prev| now.duration_since(prev.captured_at).as_secs_f64() * 10_000_000.0)
        .filter(|&e| e > 50_000.0); // > 5 ms

    let mut offset = 0usize;
    while offset + size_of::<SystemProcessInformation>() <= used_len {
        // SAFETY: Bounds verified by loop condition.
        let spi = unsafe {
            std::ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(offset)
                    .cast::<SystemProcessInformation>(),
            )
        };

        if spi.unique_process_id == pid as usize {
            let count = spi.number_of_threads as usize;
            let threads_start = offset + size_of::<SystemProcessInformation>();
            let stride = size_of::<SystemThreadInformation>();
            let available = used_len.saturating_sub(threads_start) / stride;
            let count = count.min(available);

            let mut threads = Vec::with_capacity(count);
            let mut next_times = FxHashMap::with_capacity_and_hasher(count, Default::default());

            for i in 0..count {
                let ptr_off = threads_start + i * stride;
                // SAFETY: `count <= available` ensures `ptr_off + stride <= used_len`.
                let sti = unsafe {
                    std::ptr::read_unaligned(
                        buffer
                            .as_ptr()
                            .add(ptr_off)
                            .cast::<SystemThreadInformation>(),
                    )
                };
                let tid = sti.client_id.unique_thread as u32;
                let state = ThreadState::from_raw(sti.thread_state);
                let wait_reason = if state == ThreadState::Waiting {
                    Some(ThreadWaitReason::from_raw(sti.wait_reason))
                } else {
                    None
                };

                let kernel_time = sti.kernel_time.max(0) as u64;
                let user_time = sti.user_time.max(0) as u64;
                let total_time = kernel_time.saturating_add(user_time);
                next_times.insert((tid, sti.create_time), total_time);

                let cpu_percent = if let (Some(elapsed), Some(prev)) = (elapsed_100ns, prev_sample)
                    && let Some(&prev_total) = prev.times_100ns.get(&(tid, sti.create_time))
                {
                    let delta = total_time.saturating_sub(prev_total) as f64;
                    let denom = elapsed * f64::from(logical_cpus);
                    if denom > 0.0 {
                        ((delta / denom) * 100.0).clamp(0.0, 100.0) as f32
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                let win32_start = query_thread_win32_start_address(tid);
                let start_address = win32_start.unwrap_or(sti.start_address as u64);
                let start_symbol =
                    modules.and_then(|mods| resolve_address_to_module(start_address, mods));

                threads.push(ThreadInfo {
                    tid,
                    state,
                    wait_reason,
                    priority: sti.priority,
                    base_priority: sti.base_priority,
                    context_switches: sti.context_switches,
                    kernel_time_100ns: kernel_time,
                    user_time_100ns: user_time,
                    cpu_percent,
                    start_address,
                    start_symbol,
                    create_time_100ns: sti.create_time,
                });
            }

            threads.sort_by(|a, b| {
                b.cpu_percent
                    .total_cmp(&a.cpu_percent)
                    .then_with(|| b.context_switches.cmp(&a.context_switches))
                    .then_with(|| a.tid.cmp(&b.tid))
            });

            return Ok((
                threads,
                ThreadCpuSample {
                    pid,
                    captured_at: now,
                    times_100ns: next_times,
                },
            ));
        }

        if spi.next_entry_offset == 0 {
            break;
        }
        let next = offset.saturating_add(spi.next_entry_offset as usize);
        if next <= offset || next >= used_len {
            break;
        }
        offset = next;
    }

    Err(SysError::NotFound {
        context: format!("process {pid}"),
    })
}

fn query_thread_win32_start_address(tid: u32) -> Option<u64> {
    if tid == 0 {
        return None;
    }
    let api = ntapi().ok()?;
    // SAFETY: Limited read-only thread query handle.
    let raw = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid) };
    let handle = OwnedHandle::new(raw)?;

    let mut addr: usize = 0;
    let mut ret_len = 0u32;
    // SAFETY: `addr` has exact size `size_of::<usize>()` expected by `ThreadQuerySetWin32StartAddress`.
    let status = unsafe {
        (api.NtQueryInformationThread)(
            handle.raw(),
            THREAD_QUERY_SET_WIN32_START_ADDRESS_CLASS,
            (&mut addr as *mut usize).cast::<c_void>(),
            size_of::<usize>() as u32,
            &mut ret_len,
        )
    };
    if nt_success(status) && addr != 0 {
        Some(addr as u64)
    } else {
        None
    }
}

/// Suspends a single thread by TID, returning its previous suspend count.
pub fn suspend_thread(tid: u32) -> Result<u32> {
    if tid == 0 {
        return Err(SysError::InvalidInput("invalid thread ID 0".to_string()));
    }
    // SAFETY: `GetCurrentThreadId` has no preconditions.
    if tid == unsafe { GetCurrentThreadId() } {
        return Err(SysError::AccessDenied {
            context: format!("refusing to suspend calling thread TID {tid}"),
        });
    }
    // SAFETY: Opens thread with `THREAD_SUSPEND_RESUME`.
    let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, tid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenThread(SUSPEND_RESUME, tid={tid})")))?;

    // SAFETY: `handle` is a valid owned thread handle.
    let prev = unsafe { SuspendThread(handle.raw()) };
    if prev == u32::MAX {
        return Err(SysError::last_win32(format!("SuspendThread(tid={tid})")));
    }
    Ok(prev)
}

/// Resumes a single suspended thread by TID, returning its previous suspend count.
pub fn resume_thread(tid: u32) -> Result<u32> {
    if tid == 0 {
        return Err(SysError::InvalidInput("invalid thread ID 0".to_string()));
    }
    // SAFETY: Opens thread with `THREAD_SUSPEND_RESUME`.
    let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, tid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenThread(SUSPEND_RESUME, tid={tid})")))?;

    // SAFETY: `handle` is a valid owned thread handle.
    let prev = unsafe { ResumeThread(handle.raw()) };
    if prev == u32::MAX {
        return Err(SysError::last_win32(format!("ResumeThread(tid={tid})")));
    }
    Ok(prev)
}

/// Terminates a single thread by TID (`TerminateThread` with exit code 1).
pub fn terminate_thread(tid: u32) -> Result<()> {
    if tid == 0 {
        return Err(SysError::InvalidInput("invalid thread ID 0".to_string()));
    }
    // SAFETY: `GetCurrentThreadId` has no preconditions.
    if tid == unsafe { GetCurrentThreadId() } {
        return Err(SysError::AccessDenied {
            context: format!("refusing to terminate calling thread TID {tid}"),
        });
    }
    // SAFETY: Opens thread with `THREAD_TERMINATE`.
    let raw = unsafe { OpenThread(THREAD_TERMINATE, 0, tid) };
    let handle = OwnedHandle::new(raw)
        .ok_or_else(|| SysError::last_win32(format!("OpenThread(TERMINATE, tid={tid})")))?;

    // SAFETY: `handle` is a valid owned thread handle with `THREAD_TERMINATE`.
    let ok = unsafe { TerminateThread(handle.raw(), 1) };
    if ok == 0 {
        return Err(SysError::last_win32(format!("TerminateThread(tid={tid})")));
    }
    Ok(())
}

fn query_logical_cpu_count() -> u32 {
    /// Win32 `ALL_PROCESSOR_GROUPS` (`0xFFFF`) from `winnt.h`.
    const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
    // SAFETY: `ALL_PROCESSOR_GROUPS` queries logical CPUs across all Windows processor groups (>64 cores).
    let active = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    if active > 0 {
        return active;
    }
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is valid writable storage.
    unsafe {
        GetSystemInfo(&mut info);
    }
    info.dwNumberOfProcessors.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspector::modules::enumerate_process_modules;
    use crate::process::kill_process_tree;
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn enumerates_own_threads_with_resolved_start_symbols_and_cpu_deltas() {
        let pid = std::process::id();
        let cur_tid = unsafe { GetCurrentThreadId() };
        let modules = enumerate_process_modules(pid).expect("own modules");

        let (threads1, sample1) =
            enumerate_process_threads(pid, Some(&modules), None).expect("first thread enum");
        assert!(!threads1.is_empty());
        let self_thread = threads1
            .iter()
            .find(|t| t.tid == cur_tid)
            .expect("current thread must be listed");
        assert!(self_thread.start_address != 0);
        assert!(
            self_thread.start_symbol.is_some(),
            "current thread Win32 start address should resolve to a module+offset"
        );

        std::thread::sleep(Duration::from_millis(30));
        let (threads2, _) = enumerate_process_threads(pid, Some(&modules), Some(&sample1))
            .expect("second thread enum");
        for t in &threads2 {
            assert!((0.0..=100.0).contains(&t.cpu_percent));
        }
    }

    #[test]
    fn suspend_resume_and_terminate_thread_on_child_process() {
        assert!(suspend_thread(0).is_err());
        assert!(resume_thread(0).is_err());
        assert!(terminate_thread(0).is_err());
        let cur_tid = unsafe { GetCurrentThreadId() };
        assert!(suspend_thread(cur_tid).unwrap_err().is_access_denied());
        assert!(terminate_thread(cur_tid).unwrap_err().is_access_denied());

        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 20 127.0.0.1 >NUL"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn cmd child");
        let pid = child.id();
        std::thread::sleep(Duration::from_millis(120));

        let res = (|| -> Result<()> {
            let (threads, _) = enumerate_process_threads(pid, None, None)?;
            assert!(!threads.is_empty(), "child must have at least one thread");
            let tid = threads[0].tid;

            let prev_susp = suspend_thread(tid)?;
            assert_eq!(prev_susp, 0);
            std::thread::sleep(Duration::from_millis(30));

            let (threads_after, _) = enumerate_process_threads(pid, None, None)?;
            let t = threads_after
                .iter()
                .find(|t| t.tid == tid)
                .expect("thread still exists");
            assert!(t.is_suspended(), "expected suspended state, got {t:?}");

            let prev_res = resume_thread(tid)?;
            assert!(prev_res >= 1);

            terminate_thread(tid)?;
            Ok(())
        })();

        let _ = kill_process_tree(pid);
        let _ = child.kill();
        let _ = child.wait();
        res.expect("thread actions must succeed on owned child");
    }
}
