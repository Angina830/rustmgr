use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Sender, bounded};
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};

use crate::win32::handle::OwnedHandle;
use crate::win32::ntapi::{
    OBJECT_NAME_INFORMATION_CLASS, OBJECT_TYPE_INFORMATION_CLASS, ObjectNameInformation,
    ObjectTypeInformation, UnicodeString, nt_success, ntapi,
};
use crate::win32::strings::from_wide_null;

use super::*;

/// Process-wide refcounted set of kernel object pointers (`SystemHandleTableEntryInfoEx::object`)
/// currently pinned by an abandoned `NtQueryObject` worker thread. Because the abandoned worker
/// still holds a duplicated handle to the kernel object until it unwinds, the kernel cannot free
/// or recycle that object address while its count is non-zero — so subsequent or concurrent scans
/// skip it immediately without abandoning additional workers on the same hanging pipe or
/// synchronous `ReadDirectoryChangesW` handle.
pub(super) fn active_stuck_objects() -> &'static RwLock<FxHashMap<usize, usize>> {
    static STUCK: OnceLock<RwLock<FxHashMap<usize, usize>>> = OnceLock::new();
    STUCK.get_or_init(|| RwLock::new(FxHashMap::default()))
}

pub(super) fn is_object_actively_stuck(kernel_object: usize) -> bool {
    kernel_object != 0 && active_stuck_objects().read().contains_key(&kernel_object)
}

/// Safely decodes a kernel [`UnicodeString`] only if its UTF-16 byte range lies strictly within `buf`.
pub(super) fn decode_unicode_string_in_buf(us: &UnicodeString, buf: &[u8]) -> String {
    if us.buffer.is_null() || us.length < 2 {
        return String::new();
    }
    let base = buf.as_ptr() as usize;
    let end = base.saturating_add(buf.len());
    let ptr = us.buffer as usize;
    let byte_len = usize::from(us.length) & !1;
    if byte_len == 0 || ptr < base || ptr.checked_add(byte_len).is_none_or(|e| e > end) {
        return String::new();
    }
    let start_off = ptr - base;
    let wide: Vec<u16> = buf[start_off..start_off + byte_len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    from_wide_null(&wide)
}

pub(super) struct NameQueryRequest {
    handle: OwnedHandle,
    reply: Sender<Option<String>>,
}

pub(super) enum NameQueryOutcome {
    Resolved(Option<String>),
    TimedOut,
    WorkerExhausted,
}

pub(super) const WORKER_ACTIVE: u8 = 0;
pub(super) const WORKER_ABANDONED: u8 = 1;
pub(super) const WORKER_EXITED: u8 = 2;

/// Reusable lazy timeout-isolated worker thread that runs `NtQueryObject(ObjectNameInformation)`
/// off the caller thread and cancels synchronous IRPs via `CancelSynchronousIo` on timeout.
pub(super) struct ObjectNameWorker {
    tx: Option<Sender<NameQueryRequest>>,
    thread_handle: Option<OwnedHandle>,
    worker_state: Option<Arc<AtomicU8>>,
    abandoned_object: Option<Arc<AtomicUsize>>,
    live_stuck: Arc<AtomicUsize>,
    max_abandoned: usize,
    global_stuck: &'static AtomicUsize,
    max_global_abandoned: usize,
}

impl ObjectNameWorker {
    pub(super) fn new_lazy_main(max_abandoned: usize) -> Self {
        Self {
            tx: None,
            thread_handle: None,
            worker_state: None,
            abandoned_object: None,
            live_stuck: Arc::new(AtomicUsize::new(0)),
            max_abandoned,
            global_stuck: &GLOBAL_STUCK_MAIN_WORKERS,
            max_global_abandoned: MAX_GLOBAL_ABANDONED_MAIN_WORKERS,
        }
    }

    pub(super) fn new_lazy_pipe(max_abandoned: usize) -> Self {
        Self {
            tx: None,
            thread_handle: None,
            worker_state: None,
            abandoned_object: None,
            live_stuck: Arc::new(AtomicUsize::new(0)),
            max_abandoned,
            global_stuck: &GLOBAL_STUCK_PIPE_WORKERS,
            max_global_abandoned: MAX_GLOBAL_ABANDONED_PIPE_WORKERS,
        }
    }

    fn spawn_fresh(&mut self) {
        let (tx, rx) = bounded::<NameQueryRequest>(1);
        let (ready_tx, ready_rx) = bounded::<Option<OwnedHandle>>(1);
        let state = Arc::new(AtomicU8::new(WORKER_ACTIVE));
        let abandoned_obj = Arc::new(AtomicUsize::new(0));
        let state_worker = Arc::clone(&state);
        let abandoned_obj_worker = Arc::clone(&abandoned_obj);
        let live_stuck_worker = Arc::clone(&self.live_stuck);
        let global_stuck_worker = self.global_stuck;

        let spawned = thread::Builder::new()
            .name("rustmgr-ntobj-query".to_string())
            .spawn(move || {
                struct ExitGuard {
                    state: Arc<AtomicU8>,
                    abandoned_obj: Arc<AtomicUsize>,
                    live_stuck: Arc<AtomicUsize>,
                    global_stuck: &'static AtomicUsize,
                }
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        let mut stuck = active_stuck_objects().write();
                        if self.state.swap(WORKER_EXITED, Ordering::AcqRel) == WORKER_ABANDONED {
                            let obj = self.abandoned_obj.load(Ordering::Acquire);
                            if obj != 0
                                && let Some(count) = stuck.get_mut(&obj)
                            {
                                *count = count.saturating_sub(1);
                                if *count == 0 {
                                    stuck.remove(&obj);
                                }
                            }
                            self.live_stuck.fetch_sub(1, Ordering::AcqRel);
                            self.global_stuck.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
                // Declared BEFORE `_exit_guard` so on scope exit `_exit_guard` drops FIRST
                // (clearing `active_stuck_objects`) and THEN any abandoned handle closes —
                // eliminating any kernel address-reuse (ABA) window.
                let mut abandoned_handle_slot: Option<OwnedHandle> = None;
                let _exit_guard = ExitGuard {
                    state: Arc::clone(&state_worker),
                    abandoned_obj: abandoned_obj_worker,
                    live_stuck: live_stuck_worker,
                    global_stuck: global_stuck_worker,
                };

                let real_thread = duplicate_current_thread_handle();
                let _ = ready_tx.send(real_thread);

                let mut buf = vec![0u8; 4096];
                while let Ok(req) = rx.recv() {
                    let name = query_object_name_raw(req.handle.raw(), &mut buf);
                    if state_worker.load(Ordering::Acquire) == WORKER_ABANDONED {
                        abandoned_handle_slot = Some(req.handle);
                        break;
                    }
                    // Drop handle inside worker ONLY after `NtQueryObject` returns.
                    drop(req.handle);
                    let _ = req.reply.send(name);
                }
                let _ = &abandoned_handle_slot;
            });

        if spawned.is_ok() {
            self.thread_handle = ready_rx
                .recv_timeout(Duration::from_millis(250))
                .ok()
                .flatten();
            self.tx = Some(tx);
            self.worker_state = Some(state);
            self.abandoned_object = Some(abandoned_obj);
        } else {
            self.tx = None;
            self.thread_handle = None;
            self.worker_state = None;
            self.abandoned_object = None;
        }
    }

    /// Queries `ObjectNameInformation` taking ownership of `handle` so a timed-out handle is
    /// never closed out from under a blocked kernel call.
    pub(super) fn query_name(
        &mut self,
        handle: OwnedHandle,
        kernel_object: usize,
        timeout: Duration,
    ) -> NameQueryOutcome {
        if self.live_stuck.load(Ordering::Acquire) >= self.max_abandoned
            || self.global_stuck.load(Ordering::Acquire) >= self.max_global_abandoned
        {
            return NameQueryOutcome::WorkerExhausted;
        }
        if self.tx.is_none() {
            self.spawn_fresh();
        }
        let Some(tx) = self.tx.as_ref() else {
            return NameQueryOutcome::WorkerExhausted;
        };

        let (reply_tx, reply_rx) = bounded::<Option<String>>(1);
        if tx
            .send(NameQueryRequest {
                handle,
                reply: reply_tx,
            })
            .is_err()
        {
            self.tx = None;
            self.thread_handle = None;
            self.worker_state = None;
            self.abandoned_object = None;
            return NameQueryOutcome::WorkerExhausted;
        }

        match reply_rx.recv_timeout(timeout) {
            Ok(name) => NameQueryOutcome::Resolved(name),
            Err(_) => {
                // Attempt to cancel the blocking synchronous IRP on the worker thread.
                if let Some(th) = &self.thread_handle {
                    // SAFETY: `th` is a valid real thread handle duplicated from the worker thread.
                    unsafe {
                        CancelSynchronousIo(th.raw());
                    }
                }
                // Give the worker a brief window to unwind cleanly after cancellation.
                if let Ok(name) = reply_rx.recv_timeout(CANCEL_GRACE_TIMEOUT) {
                    // Worker recovered cleanly — keep reusing it!
                    return match name {
                        Some(n) => NameQueryOutcome::Resolved(Some(n)),
                        None => NameQueryOutcome::TimedOut,
                    };
                }

                // Uncancellable driver hang: mark this worker abandoned under the stuck-object
                // lock so `ExitGuard` either sees `WORKER_ABANDONED` (and cleans up on exit) or
                // already transitioned to `WORKER_EXITED` (so we skip double-counting).
                if let Some(state) = self.worker_state.take() {
                    let abandoned_obj = self.abandoned_object.take();
                    let mut stuck = active_stuck_objects().write();
                    if state
                        .compare_exchange(
                            WORKER_ACTIVE,
                            WORKER_ABANDONED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        if kernel_object != 0 {
                            if let Some(slot) = abandoned_obj {
                                slot.store(kernel_object, Ordering::Release);
                            }
                            *stuck.entry(kernel_object).or_insert(0) += 1;
                        }
                        self.live_stuck.fetch_add(1, Ordering::AcqRel);
                        self.global_stuck.fetch_add(1, Ordering::AcqRel);
                    }
                }
                self.tx = None;
                self.thread_handle = None;
                self.abandoned_object = None;
                NameQueryOutcome::TimedOut
            }
        }
    }
}

pub(super) fn duplicate_current_thread_handle() -> Option<OwnedHandle> {
    let mut raw: HANDLE = null_mut();
    // SAFETY: Duplicates the current thread pseudo-handle into a real thread handle valid across threads.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut raw,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok != 0 { OwnedHandle::new(raw) } else { None }
}
pub(super) fn query_object_type_name(handle: HANDLE, buf: &mut Vec<u8>) -> Option<String> {
    query_object_type_info_with_index(handle, buf).map(|(name, _)| name)
}

pub(super) fn query_object_type_info_with_index(
    handle: HANDLE,
    buf: &mut Vec<u8>,
) -> Option<(String, u8)> {
    let api = ntapi().ok()?;
    if buf.len() < 1024 {
        buf.resize(1024, 0);
    }
    let mut ret_len = 0u32;
    // SAFETY: `ObjectTypeInformation` reads kernel object type metadata without dispatching file IRPs.
    let status = unsafe {
        (api.NtQueryObject)(
            handle,
            OBJECT_TYPE_INFORMATION_CLASS,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) || buf.len() < size_of::<ObjectTypeInformation>() {
        return None;
    }
    let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
        ret_len as usize
    } else {
        buf.len()
    };
    // SAFETY: `buf` begins with a kernel-populated `ObjectTypeInformation`.
    let info = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<ObjectTypeInformation>()) };
    let name = decode_unicode_string_in_buf(&info.type_name, &buf[..valid_len]);
    if name.is_empty() {
        None
    } else {
        Some((name, info.type_index))
    }
}

pub(super) fn query_object_name_raw(handle: HANDLE, buf: &mut Vec<u8>) -> Option<String> {
    let api = ntapi().ok()?;
    if buf.len() < 2048 {
        buf.resize(2048, 0);
    }
    let mut ret_len = 0u32;
    // SAFETY: `buf` is valid writable memory of `buf.len()` bytes.
    let mut status = unsafe {
        (api.NtQueryObject)(
            handle,
            OBJECT_NAME_INFORMATION_CLASS,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut ret_len,
        )
    };
    if !nt_success(status) && ret_len > buf.len() as u32 && (ret_len as usize) <= 65_536 {
        buf.resize(ret_len as usize + 64, 0);
        // SAFETY: Resized `buf` matches kernel-requested `ret_len`.
        status = unsafe {
            (api.NtQueryObject)(
                handle,
                OBJECT_NAME_INFORMATION_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
    }
    if !nt_success(status) || buf.len() < size_of::<ObjectNameInformation>() {
        return None;
    }
    let valid_len = if ret_len > 0 && (ret_len as usize) <= buf.len() {
        ret_len as usize
    } else {
        buf.len()
    };
    // SAFETY: `buf` begins with `ObjectNameInformation`.
    let oni = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<ObjectNameInformation>()) };
    let name = decode_unicode_string_in_buf(&oni.name, &buf[..valid_len]);
    if name.is_empty() { None } else { Some(name) }
}
