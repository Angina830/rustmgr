//! Background telemetry polling engine publishing immutable snapshots via `ArcSwap`.
//!
//! Guarantees zero UI-thread blocking: consumers call [`TelemetryPoller::snapshot`]
//! which performs a single wait-free atomic load of `Arc<SystemSnapshot>`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use tracing::{debug, warn};

use crate::error::Result;
use crate::snapshot::SystemSnapshot;

/// Default polling interval (1 second).
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Visibility-gated demand flags controlling which heavyweight Windows collectors,
/// PDH queries, DXGI adapters, and history buffers [`TelemetryPoller`] keeps active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectorDemand {
    pub minimized: bool,
    pub cpu_pdh: bool,
    pub disk_pdh: bool,
    pub gpu_pdh: bool,
    pub gpu_dxgi: bool,
    pub network: bool,
    pub perf_history: bool,
    pub app_history: bool,
}

impl CollectorDemand {
    /// Minimal demand for the default Processes / Details / Services / Startup tabs.
    #[must_use]
    pub const fn processes_default(gpu_col: bool, net_col: bool) -> Self {
        Self {
            minimized: false,
            cpu_pdh: false,
            disk_pdh: false,
            gpu_pdh: gpu_col,
            gpu_dxgi: false,
            network: net_col,
            perf_history: false,
            app_history: false,
        }
    }

    /// Full demand for the Performance tab (all PDH queries, DXGI VRAM, network, and rolling history).
    #[must_use]
    pub const fn performance() -> Self {
        Self {
            minimized: false,
            cpu_pdh: true,
            disk_pdh: true,
            gpu_pdh: true,
            gpu_dxgi: true,
            network: true,
            perf_history: true,
            app_history: false,
        }
    }

    /// Idle/minimized demand releasing PDH, DXGI, process buffers, and app history.
    #[must_use]
    pub const fn minimized() -> Self {
        Self {
            minimized: true,
            cpu_pdh: false,
            disk_pdh: false,
            gpu_pdh: false,
            gpu_dxgi: false,
            network: false,
            perf_history: false,
            app_history: false,
        }
    }
}

impl Default for CollectorDemand {
    fn default() -> Self {
        Self::processes_default(true, true)
    }
}

/// Trait implemented by snapshot collectors (live Windows collector or deterministic test double).
pub trait SnapshotProducer: Send + 'static {
    /// Collects the next immutable [`SystemSnapshot`] given the previous sequence number.
    fn collect_next(&mut self, next_sequence: u64) -> Result<SystemSnapshot>;

    /// Optional hook invoked right before an explicit user-triggered refresh (`refresh_now`)
    /// so collectors can bypass staggered caches (e.g. EcoQoS state or volume capacities).
    fn on_explicit_refresh(&mut self) {}

    /// Optional hook invoked immediately when [`TelemetryPoller::set_demand`] changes active
    /// collector visibility/tab requirements.
    fn on_demand_changed(&mut self, _demand: CollectorDemand) {}
}

/// Optional GUI-agnostic wake/repaint hook invoked whenever a new snapshot is published.
pub type RepaintCallback = Arc<dyn Fn() + Send + Sync>;

/// Configuration for [`TelemetryPoller`].
#[derive(Clone)]
pub struct PollerConfig {
    /// Interval between consecutive automatic polls.
    pub interval: Duration,
    /// Optional shorter wait after the very first snapshot so rate/CPU% counters
    /// populate quickly without waiting a full `interval`.
    pub warmup_interval: Option<Duration>,
    /// Whether polling starts in the paused state.
    pub start_paused: bool,
    /// Optional callback invoked on the background thread right after publishing a new snapshot.
    pub on_snapshot: Option<RepaintCallback>,
}

impl std::fmt::Debug for PollerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollerConfig")
            .field("interval", &self.interval)
            .field("warmup_interval", &self.warmup_interval)
            .field("start_paused", &self.start_paused)
            .field("has_on_snapshot", &self.on_snapshot.is_some())
            .finish()
    }
}

impl Default for PollerConfig {
    fn default() -> Self {
        Self {
            interval: DEFAULT_POLL_INTERVAL,
            warmup_interval: None,
            start_paused: false,
            on_snapshot: None,
        }
    }
}

enum ControlMsg {
    RefreshNow,
    IntervalChanged,
    UpdateDemand(CollectorDemand),
    Shutdown,
}

/// Background polling controller exposing lock-free [`SystemSnapshot`] reads.
pub struct TelemetryPoller {
    latest: Arc<ArcSwap<SystemSnapshot>>,
    paused: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
    ctrl_tx: Sender<ControlMsg>,
    worker: Option<JoinHandle<()>>,
}

impl TelemetryPoller {
    /// Starts a new background polling thread driving `producer`.
    pub fn start<P: SnapshotProducer>(producer: P, config: PollerConfig) -> Result<Self> {
        Self::start_with_factory(move || producer, config)
    }

    /// Starts a new background polling thread constructing the [`SnapshotProducer`]
    /// inside the worker thread so heavy initialization never blocks the UI thread.
    pub fn start_with_factory<F, P>(factory: F, config: PollerConfig) -> Result<Self>
    where
        F: FnOnce() -> P + Send + 'static,
        P: SnapshotProducer,
    {
        let initial_interval = config.interval.max(Duration::from_millis(50));
        let latest = Arc::new(ArcSwap::from(SystemSnapshot::empty_arc()));
        let paused = Arc::new(AtomicBool::new(config.start_paused));
        let interval_ms = Arc::new(AtomicU64::new(initial_interval.as_millis() as u64));
        let (ctrl_tx, ctrl_rx) = unbounded();

        let latest_worker = Arc::clone(&latest);
        let paused_worker = Arc::clone(&paused);
        let interval_worker = Arc::clone(&interval_ms);
        let warmup_interval = config.warmup_interval;
        let on_snapshot = config.on_snapshot;

        let worker = thread::Builder::new()
            .name("rustmgr-poller".to_string())
            .spawn(move || {
                let producer = factory();
                run_poller_loop(
                    producer,
                    latest_worker,
                    paused_worker,
                    interval_worker,
                    warmup_interval,
                    ctrl_rx,
                    on_snapshot,
                );
            })?;

        Ok(Self {
            latest,
            paused,
            interval_ms,
            ctrl_tx,
            worker: Some(worker),
        })
    }

    /// Wait-free atomic load of the latest published [`SystemSnapshot`].
    #[must_use]
    pub fn snapshot(&self) -> Arc<SystemSnapshot> {
        self.latest.load_full()
    }

    /// Pauses or resumes periodic background polling.
    ///
    /// While paused, [`Self::snapshot`] continues returning the frozen snapshot.
    pub fn set_paused(&self, paused: bool) {
        let was_paused = self.paused.swap(paused, Ordering::SeqCst);
        if was_paused && !paused {
            // Wake immediately upon resume so the user does not wait a full interval.
            let _ = self.ctrl_tx.send(ControlMsg::RefreshNow);
        }
    }

    /// Returns `true` if periodic polling is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Requests an immediate out-of-band refresh (works even while paused).
    pub fn refresh_now(&self) {
        let _ = self.ctrl_tx.send(ControlMsg::RefreshNow);
    }

    /// Updates the polling interval (clamped to a minimum of 50ms).
    pub fn set_interval(&self, interval: Duration) {
        let clamped = interval.max(Duration::from_millis(50));
        self.interval_ms
            .store(clamped.as_millis() as u64, Ordering::SeqCst);
        let _ = self.ctrl_tx.send(ControlMsg::IntervalChanged);
    }

    /// Updates visibility-gated collector demand flags, waking the poller thread immediately.
    pub fn set_demand(&self, demand: CollectorDemand) {
        let _ = self.ctrl_tx.send(ControlMsg::UpdateDemand(demand));
    }

    /// Returns the active polling interval.
    #[must_use]
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.interval_ms.load(Ordering::SeqCst))
    }
}

impl Drop for TelemetryPoller {
    fn drop(&mut self) {
        let _ = self.ctrl_tx.send(ControlMsg::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_poller_loop<P: SnapshotProducer>(
    mut producer: P,
    latest: Arc<ArcSwap<SystemSnapshot>>,
    paused: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
    warmup_interval: Option<Duration>,
    ctrl_rx: Receiver<ControlMsg>,
    on_snapshot: Option<RepaintCallback>,
) {
    let mut sequence = 0u64;

    // Collect an initial snapshot immediately unless started paused.
    if !paused.load(Ordering::SeqCst) {
        collect_and_publish(&mut producer, &mut sequence, &latest, &on_snapshot);
    }

    let mut pending_warmup = if paused.load(Ordering::SeqCst) {
        None
    } else {
        warmup_interval
    };

    loop {
        let wait_duration = pending_warmup
            .take()
            .map(|w| w.max(Duration::from_millis(20)))
            .unwrap_or_else(|| Duration::from_millis(interval_ms.load(Ordering::SeqCst).max(50)));
        match ctrl_rx.recv_timeout(wait_duration) {
            Ok(ControlMsg::Shutdown) => {
                debug!("telemetry poller shutting down cleanly");
                break;
            }
            Ok(ControlMsg::RefreshNow) => {
                producer.on_explicit_refresh();
                collect_and_publish(&mut producer, &mut sequence, &latest, &on_snapshot);
            }
            Ok(ControlMsg::IntervalChanged) => {
                // Loop restarts with updated interval_ms.
            }
            Ok(ControlMsg::UpdateDemand(demand)) => {
                producer.on_demand_changed(demand);
                if !paused.load(Ordering::SeqCst) {
                    collect_and_publish(&mut producer, &mut sequence, &latest, &on_snapshot);
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if !paused.load(Ordering::SeqCst) {
                    collect_and_publish(&mut producer, &mut sequence, &latest, &on_snapshot);
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn collect_and_publish<P: SnapshotProducer>(
    producer: &mut P,
    sequence: &mut u64,
    latest: &ArcSwap<SystemSnapshot>,
    on_snapshot: &Option<RepaintCallback>,
) {
    let start = Instant::now();
    let next_seq = sequence.saturating_add(1);
    match producer.collect_next(next_seq) {
        Ok(mut snap) => {
            snap.sequence = next_seq;
            if snap.collection_duration.is_zero() {
                snap.collection_duration = start.elapsed();
            }
            *sequence = next_seq;
            latest.store(Arc::new(snap));
            if let Some(cb) = on_snapshot {
                cb();
            }
        }
        Err(err) => {
            warn!(error = %err, sequence = next_seq, "telemetry poll failed; keeping previous snapshot");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct CountingProducer;

    impl SnapshotProducer for CountingProducer {
        fn collect_next(&mut self, next_sequence: u64) -> Result<SystemSnapshot> {
            let mut s = SystemSnapshot::empty();
            s.sequence = next_sequence;
            Ok(s)
        }
    }

    #[test]
    fn poller_publishes_snapshots_supports_pause_resume_and_callback() {
        let notify_count = Arc::new(AtomicUsize::new(0));
        let notify_clone = Arc::clone(&notify_count);

        let poller = TelemetryPoller::start(
            CountingProducer,
            PollerConfig {
                interval: Duration::from_millis(60),
                warmup_interval: None,
                start_paused: false,
                on_snapshot: Some(Arc::new(move || {
                    notify_clone.fetch_add(1, Ordering::SeqCst);
                })),
            },
        )
        .expect("poller must start");

        thread::sleep(Duration::from_millis(180));
        let seq_running = poller.snapshot().sequence;
        assert!(seq_running >= 2, "expected >=2 ticks, got {seq_running}");
        assert!(notify_count.load(Ordering::SeqCst) >= 2);

        poller.set_paused(true);
        assert!(poller.is_paused());
        thread::sleep(Duration::from_millis(30));
        let seq_paused_start = poller.snapshot().sequence;
        thread::sleep(Duration::from_millis(160));
        assert_eq!(
            poller.snapshot().sequence,
            seq_paused_start,
            "sequence must freeze while paused"
        );

        // Explicit manual refresh still works while paused.
        poller.refresh_now();
        thread::sleep(Duration::from_millis(40));
        assert_eq!(poller.snapshot().sequence, seq_paused_start + 1);

        // Resuming wakes polling immediately.
        poller.set_paused(false);
        thread::sleep(Duration::from_millis(100));
        assert!(poller.snapshot().sequence > seq_paused_start + 1);
    }
}
