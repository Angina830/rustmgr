use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use sys_core::error::{Result, SysError};
use sys_core::ifeo::IfeoUnhookGuard;
use sys_core::service_ipc::MAX_NATIVE_TASKMGR_WINDOW_MS;
use tracing::warn;

use super::*;

// ============================================================================
// Server-Side Timed IFEO Escape-Hatch Watchdog
// ============================================================================

/// Active RAII lease returned by an [`IfeoWatchdogBackend`] when IFEO is temporarily unhooked.
pub trait IfeoUnhookLease: Send {
    /// Returns `true` if a `Debugger` value was actually unhooked and will be restored.
    fn was_hooked(&self) -> bool;
    /// Restores the snapshotted `Debugger` value immediately (idempotent).
    fn restore_now(&mut self) -> Result<()>;
}

/// Registry backend abstraction powering [`IfeoWatchdog`] (live HKLM in production, mock in tests).
pub trait IfeoWatchdogBackend: Send + Sync + 'static {
    /// Snapshots and temporarily removes the IFEO `Debugger` value.
    fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>>;
}

/// Live Windows registry lease wrapping [`IfeoUnhookGuard`] (auto-restores even on panic/drop).
pub(super) struct LiveIfeoLease(IfeoUnhookGuard);

impl IfeoUnhookLease for LiveIfeoLease {
    fn was_hooked(&self) -> bool {
        self.0.was_hooked()
    }

    fn restore_now(&mut self) -> Result<()> {
        self.0.restore_now()
    }
}

/// Production registry backend delegating to [`IfeoUnhookGuard::acquire`].
pub(super) struct LiveIfeoBackend;

impl IfeoWatchdogBackend for LiveIfeoBackend {
    fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>> {
        let guard = IfeoUnhookGuard::acquire()?;
        Ok(Box::new(LiveIfeoLease(guard)))
    }
}

/// Metadata returned when [`IfeoWatchdog::begin_unhook`] grants a bounded temporary window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogLeaseGrant {
    /// Non-zero opaque lease token passed back to `EndNativeTaskmgrLaunch` (0 if IFEO was inactive).
    pub token: u64,
    /// Actual bounded server-side timeout in milliseconds before forced auto-restore.
    pub expires_in_ms: u32,
    /// `true` if IFEO was active and temporarily unhooked; `false` if IFEO was already disabled.
    pub was_hooked: bool,
}

pub(super) struct ActiveUnhookState {
    token: u64,
    deadline: Instant,
    lease: Box<dyn IfeoUnhookLease>,
}

pub(super) struct WatchdogShared {
    active: Option<ActiveUnhookState>,
    stopping: bool,
}

/// Server-side watchdog guaranteeing that any temporary IFEO escape-hatch unhook is
/// AUTOMATICALLY restored:
/// 1. Immediately when the client calls `EndNativeTaskmgrLaunch`,
/// 2. Automatically upon deadline expiration (hard-capped at [`MAX_NATIVE_TASKMGR_WINDOW_MS`])
///    even if the UI client crashes or hangs, AND
/// 3. Immediately upon service shutdown or [`Drop`].
pub struct IfeoWatchdog {
    backend: Arc<dyn IfeoWatchdogBackend>,
    min_window: Duration,
    max_window: Duration,
    next_token: AtomicU64,
    state: Arc<(Mutex<WatchdogShared>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl IfeoWatchdog {
    /// Starts the production IFEO watchdog backed by the live HKLM registry.
    pub fn new() -> Result<Self> {
        Self::with_backend_and_bounds(
            Arc::new(LiveIfeoBackend),
            Duration::from_millis(u64::from(MIN_UNHOOK_WINDOW_MS)),
            Duration::from_millis(u64::from(MAX_NATIVE_TASKMGR_WINDOW_MS)),
        )
    }

    /// Starts a watchdog with an explicit backend and `[min_window, max_window]` duration bounds.
    pub fn with_backend_and_bounds(
        backend: Arc<dyn IfeoWatchdogBackend>,
        min_window: Duration,
        max_window: Duration,
    ) -> Result<Self> {
        let state = Arc::new((
            Mutex::new(WatchdogShared {
                active: None,
                stopping: false,
            }),
            Condvar::new(),
        ));

        let worker_state = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("rustmgr-svc-ifeo-watchdog".to_string())
            .spawn(move || run_watchdog_loop(&worker_state))?;

        Ok(Self {
            backend,
            min_window,
            max_window,
            next_token: AtomicU64::new(1),
            state,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// Snapshots and temporarily unhooks IFEO under a hard server-side watchdog timer.
    pub fn begin_unhook(&self, requested: Duration) -> Result<WatchdogLeaseGrant> {
        let clamped = requested.clamp(self.min_window, self.max_window);
        let expires_in_ms = clamped.as_millis().min(u128::from(u32::MAX)) as u32;

        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock();
        if guard.stopping {
            return Err(SysError::Service {
                name: sys_core::service_ipc::SERVICE_NAME.to_string(),
                code: 0,
                context: "service is shutting down; refusing new IFEO unhook lease".to_string(),
            });
        }

        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + clamped;

        if let Some(existing) = guard.active.as_mut() {
            // Preserve the original snapshotted Debugger lease while issuing a fresh token
            // and resetting the bounded watchdog deadline.
            existing.token = token;
            existing.deadline = deadline;
            cvar.notify_all();
            return Ok(WatchdogLeaseGrant {
                token,
                expires_in_ms,
                was_hooked: true,
            });
        }

        let lease = self.backend.acquire_unhook()?;
        if !lease.was_hooked() {
            return Ok(WatchdogLeaseGrant {
                token: 0,
                expires_in_ms,
                was_hooked: false,
            });
        }

        guard.active = Some(ActiveUnhookState {
            token,
            deadline,
            lease,
        });
        cvar.notify_all();

        Ok(WatchdogLeaseGrant {
            token,
            expires_in_ms,
            was_hooked: true,
        })
    }

    /// Ends an active unhook lease matching `token` and restores the snapshotted `Debugger`
    /// value immediately.
    ///
    /// Returns `Ok(true)` if an active lease was restored, or `Ok(false)` if no matching active
    /// lease existed (for example already auto-restored by the watchdog or IFEO was inactive).
    pub fn end_unhook(&self, token: u64) -> Result<bool> {
        if token == 0 {
            return Ok(false);
        }
        let mut taken: Option<ActiveUnhookState> = None;
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            if guard
                .active
                .as_ref()
                .is_some_and(|active| active.token == token)
            {
                taken = guard.active.take();
                cvar.notify_all();
            }
        }
        if let Some(mut active) = taken {
            active.lease.restore_now()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Immediately restores any active temporary IFEO unhook regardless of token
    /// (called prior to explicit `EnableIfeo` / `DisableIfeo` and during service shutdown).
    pub fn restore_now_if_active(&self) -> Result<bool> {
        let taken = {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            let entry = guard.active.take();
            if entry.is_some() {
                cvar.notify_all();
            }
            entry
        };
        if let Some(mut active) = taken {
            active.lease.restore_now()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns `true` if a temporary IFEO unhook lease is currently armed.
    #[cfg(test)]
    #[must_use]
    pub fn has_active_lease(&self) -> bool {
        self.state.0.lock().active.is_some()
    }

    /// Stops the watchdog thread cleanly and guarantees any active temporary IFEO unhook
    /// is restored before returning.
    pub fn shutdown(&self) {
        let pending = {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            guard.stopping = true;
            cvar.notify_all();
            guard.active.take()
        };

        if let Some(mut active) = pending
            && let Err(err) = active.lease.restore_now()
        {
            warn!(
                token = active.token,
                error = %err,
                "failed to restore active IFEO lease during watchdog shutdown"
            );
        }

        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IfeoWatchdog {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) fn run_watchdog_loop(shared: &(Mutex<WatchdogShared>, Condvar)) {
    let (lock, cvar) = shared;
    let mut guard = lock.lock();
    loop {
        if guard.stopping {
            if let Some(mut active) = guard.active.take() {
                drop(guard);
                if let Err(err) = active.lease.restore_now() {
                    warn!(error = %err, "watchdog failed to restore IFEO on stop");
                }
                return;
            }
            return;
        }

        let Some(deadline) = guard.active.as_ref().map(|a| a.deadline) else {
            cvar.wait(&mut guard);
            continue;
        };

        let now = Instant::now();
        if now >= deadline {
            if let Some(mut active) = guard.active.take() {
                // Release mutex while performing registry I/O.
                drop(guard);
                warn!(
                    token = active.token,
                    "temporary IFEO escape-hatch lease expired without EndNativeTaskmgrLaunch; auto-restoring Debugger"
                );
                if let Err(err) = active.lease.restore_now() {
                    warn!(
                        token = active.token,
                        error = %err,
                        "watchdog auto-restore of IFEO Debugger failed"
                    );
                }
                guard = lock.lock();
            }
        } else {
            let _ = cvar.wait_until(&mut guard, deadline);
        }
    }
}
