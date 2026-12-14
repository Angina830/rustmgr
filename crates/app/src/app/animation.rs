use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, ScrollDelta, ScrollHandle, ScrollWheelEvent, Window, point, px};
use rustc_hash::FxHashSet;
use sys_core::process::{ProcessInfo, ProcessKey};
use sys_core::snapshot::SystemSnapshot;

use super::*;

/// Identifies each vertically scrollable view/panel driven by the shared smooth mouse-wheel
/// interpolator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollTarget {
    Processes = 0,
    LessDetails = 1,
    PerfRail = 2,
    PerfDetail = 3,
    AppHistory = 4,
    Startup = 5,
    Users = 6,
    Details = 7,
    Services = 8,
    Settings = 9,
    Inspector = 10,
    InspectorList = 11,
}

impl ScrollTarget {
    pub(crate) const COUNT: usize = 12;
    pub(crate) const ALL: [Self; Self::COUNT] = [
        Self::Processes,
        Self::LessDetails,
        Self::PerfRail,
        Self::PerfDetail,
        Self::AppHistory,
        Self::Startup,
        Self::Users,
        Self::Details,
        Self::Services,
        Self::Settings,
        Self::Inspector,
        Self::InspectorList,
    ];
}

#[derive(Clone, Debug)]
pub(crate) struct SmoothScrollState {
    pub(crate) anim: ScalarAnim,
    pub(crate) active: bool,
    pub(crate) last_y: f32,
    pub(crate) last_written_y: f32,
}

impl Default for SmoothScrollState {
    fn default() -> Self {
        Self {
            anim: ScalarAnim::stationary(0.0),
            active: false,
            last_y: 0.0,
            last_written_y: 0.0,
        }
    }
}

/// Lightweight cubic ease-out scalar tween used for sidebar, inspector, group expand, and smooth scroll.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScalarAnim {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) started_at: Instant,
    pub(crate) duration_ms: f32,
}

impl ScalarAnim {
    pub(crate) fn stationary(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            // Avoid unchecked `Instant::now() - Duration::from_secs(1)`, which panics if system
            // monotonic uptime is < 1s; `from == to` already keeps `is_active() == false`.
            started_at: Instant::now(),
            duration_ms: 1.0,
        }
    }

    pub(crate) fn between(from: f32, to: f32, duration_ms: f32) -> Self {
        Self {
            from,
            to,
            started_at: Instant::now(),
            duration_ms: duration_ms.max(1.0),
        }
    }

    pub(crate) fn animate_to(&mut self, target: f32, duration_ms: f32) {
        let cur = self.value();
        if (cur - target).abs() < 0.001 && (self.to - target).abs() < 0.001 {
            self.from = target;
            self.to = target;
            return;
        }
        self.from = cur;
        self.to = target;
        self.started_at = Instant::now();
        self.duration_ms = duration_ms.max(1.0);
    }

    pub(crate) fn value(&self) -> f32 {
        let elapsed_ms = self.started_at.elapsed().as_secs_f32() * 1000.0;
        let t = (elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        // Cubic ease-out
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    pub(crate) fn is_active(&self) -> bool {
        (self.to - self.from).abs() > 0.001
            && self.started_at.elapsed().as_secs_f32() * 1000.0 < self.duration_ms
    }
}

/// Preset update speed choices matching Windows Task Manager.
pub const UPDATE_SPEEDS_MS: [(u64, &str); 3] = [(500, "0.5s"), (1000, "1.0s"), (2000, "2.0s")];

pub(crate) const SIDEBAR_EXPANDED_WIDTH: f32 = 228.0;
pub(crate) const SIDEBAR_COLLAPSED_WIDTH: f32 = 48.0;
pub(crate) const MOTION_DURATION_MS: f32 = 180.0;
/// Frame pacing for full-width Performance oscilloscope scrolling (~20 FPS).
/// A 60-second chart across ~880px advances ~14.7 px/sec (~0.73 px/frame at 20 FPS),
/// staying strictly sub-pixel smooth while slashing GPU/CPU path tessellation overhead.
pub(crate) const PERF_CHART_FRAME_INTERVAL: Duration = Duration::from_millis(50);
/// Frame pacing for `Performance -> CPU -> Logical Processors` multi-core grids (~10 FPS).
/// Compact ~180px core tiles advance only ~3 px/sec (~0.30 px/frame at 10 FPS — >3 frames
/// per pixel), cutting 12–32 core tile tessellation CPU by ~3x with identical smoothness.
pub(crate) const PERF_PER_CORE_FRAME_INTERVAL: Duration = Duration::from_millis(100);
/// Frame pacing for Eco 1 FPS charts mode (discrete 1000ms redraws, zero smooth animation loop).
pub(crate) const PERF_ECO_FRAME_INTERVAL: Duration = Duration::from_millis(1000);
/// Coalesced low-overhead frame pacing (8 FPS) exclusively while spawn/exit flash highlights fade.
pub(crate) const FLASH_ANIM_INTERVAL: Duration = Duration::from_millis(125);
pub(crate) const SPAWN_FLASH_DURATION: Duration = Duration::from_millis(1800);
pub(crate) const EXIT_FLASH_DURATION: Duration = Duration::from_millis(1400);
pub(crate) const MAX_EXITING_FLASHES: usize = 24;

#[must_use]
pub(crate) fn perf_chart_should_animate(
    window_active: bool,
    perf_visible: bool,
    is_paused: bool,
    sequence: u64,
) -> bool {
    window_active && perf_visible && !is_paused && sequence > 1
}

#[must_use]
pub(crate) fn perf_chart_frame_interval(
    resource: &PerfResource,
    cpu_view: CpuChartView,
    eco_1fps: bool,
) -> Duration {
    if eco_1fps {
        PERF_ECO_FRAME_INTERVAL
    } else if matches!(resource, PerfResource::Cpu) && cpu_view == CpuChartView::PerCore {
        PERF_PER_CORE_FRAME_INTERVAL
    } else {
        PERF_CHART_FRAME_INTERVAL
    }
}

impl RustMgrApp {
    /// Prunes exited process keys from sets so long-running sessions never grow unbounded.
    pub(super) fn prune_stale_state(&mut self) {
        if self.collapsed_tree_nodes.len() > 64 {
            let live: FxHashSet<ProcessKey> = self
                .snapshot
                .processes
                .iter()
                .map(ProcessInfo::key)
                .collect();
            self.collapsed_tree_nodes.retain(|k| live.contains(k));
        }
        // If selected process exited, keep closing snapshot briefly and animate inspector shut.
        if !self.window_minimized_or_hidden
            && !self.snapshot.processes.is_empty()
            && let Some(sel_key) = self.selected_process
        {
            let still_alive = self.snapshot.processes.iter().any(|p| p.key() == sel_key);
            if !still_alive {
                self.selected_process = None;
                self.selected_priority = None;
                self.pinned_anchor = None;
                self.inspector.reset_for_target(None);
                self.inspector_anim.animate_to(0.0, MOTION_DURATION_MS);
            }
        }
    }

    pub(crate) fn apply_incoming_snapshot(
        &mut self,
        snap: Arc<SystemSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let measured_ms = now.duration_since(self.last_tick_at).as_secs_f32() * 1000.0;
        let target_ms = self.prefs.poll_interval_ms as f32;
        if measured_ms >= target_ms * 0.5 && measured_ms <= target_ms * 1.8 {
            self.tick_interval_ms = (self.tick_interval_ms * 0.7 + measured_ms * 0.3)
                .clamp(target_ms * 0.75, target_ms * 1.35);
        } else {
            self.tick_interval_ms = target_ms;
        }

        if self.prefs.highlight_process_lifecycle
            && !self.window_minimized_or_hidden
            && !snap.processes.is_empty()
        {
            let mut next_keys: FxHashSet<ProcessKey> =
                FxHashSet::with_capacity_and_hasher(snap.processes.len(), Default::default());
            if self.known_process_keys.is_empty() {
                for p in &snap.processes {
                    if p.pid != 0 {
                        next_keys.insert(p.key());
                    }
                }
            } else {
                for p in &snap.processes {
                    if p.pid == 0 {
                        continue;
                    }
                    let key = p.key();
                    next_keys.insert(key);
                    if !self.known_process_keys.contains(&key) {
                        self.spawn_flashes.insert(key, now);
                    }
                }
                for old_p in &self.snapshot.processes {
                    if old_p.pid != 0 && !next_keys.contains(&old_p.key()) {
                        self.exiting_flashes.push((old_p.clone(), now));
                    }
                }
                if self.exiting_flashes.len() > MAX_EXITING_FLASHES {
                    let excess = self.exiting_flashes.len() - MAX_EXITING_FLASHES;
                    self.exiting_flashes.drain(0..excess);
                }
            }
            self.known_process_keys = next_keys;
        } else {
            self.known_process_keys.clear();
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
        }

        self.spawn_flashes
            .retain(|_, started| now.saturating_duration_since(*started) < SPAWN_FLASH_DURATION);
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);

        self.snapshot = snap;
        self.last_tick_at = now;
        self.prune_stale_state();
        self.trigger_port_search_if_needed(cx);
        self.projected_dirty = true;
        self.update_tray_tooltip();
    }

    #[must_use]
    pub(crate) fn spawn_flash_fraction(&self, key: ProcessKey) -> f32 {
        if !self.prefs.highlight_process_lifecycle {
            return 0.0;
        }
        let Some(&started) = self.spawn_flashes.get(&key) else {
            return 0.0;
        };
        let elapsed = started.elapsed();
        if elapsed >= SPAWN_FLASH_DURATION {
            return 0.0;
        }
        (1.0 - elapsed.as_secs_f32() / SPAWN_FLASH_DURATION.as_secs_f32()).clamp(0.0, 1.0)
    }

    #[must_use]
    pub(super) fn active_exiting_rows(&mut self) -> Vec<(ProcessInfo, f32)> {
        if !self.prefs.highlight_process_lifecycle || self.exiting_flashes.is_empty() {
            self.exiting_flashes.clear();
            return Vec::new();
        }
        let now = Instant::now();
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);
        self.exiting_flashes
            .iter()
            .filter_map(|(proc, started)| {
                let elapsed = now.saturating_duration_since(*started);
                if elapsed >= EXIT_FLASH_DURATION {
                    None
                } else {
                    let fade = (1.0 - elapsed.as_secs_f32() / EXIT_FLASH_DURATION.as_secs_f32())
                        .clamp(0.0, 1.0);
                    Some((proc.clone(), fade))
                }
            })
            .collect()
    }

    #[must_use]
    pub(super) fn has_active_flashes(&mut self) -> bool {
        if !self.prefs.highlight_process_lifecycle {
            self.spawn_flashes.clear();
            self.exiting_flashes.clear();
            return false;
        }
        let now = Instant::now();
        self.spawn_flashes
            .retain(|_, started| now.saturating_duration_since(*started) < SPAWN_FLASH_DURATION);
        self.exiting_flashes
            .retain(|(_, started)| now.saturating_duration_since(*started) < EXIT_FLASH_DURATION);
        !self.spawn_flashes.is_empty() || !self.exiting_flashes.is_empty()
    }

    /// Advances the phase-locked continuous oscilloscope head (`chart_scroll_head`) by `dt`
    /// with gentle proportional drift correction so charts glide at constant C1 velocity with
    /// zero tick snap-back and zero freeze even across early/late OS scheduling jitter.
    pub(crate) fn advance_chart_scroll(&mut self, window_active: bool) {
        self.last_window_active = window_active;
        let now = Instant::now();
        let dt_secs = now
            .duration_since(self.chart_last_frame_at)
            .as_secs_f64()
            .clamp(0.0, 0.15);
        self.chart_last_frame_at = now;

        let seq = self.snapshot.sequence as f64;
        if seq <= 1.0 || self.prefs.eco_charts_1fps || !window_active {
            self.chart_scroll_head = seq;
            return;
        }
        if self.is_paused {
            return;
        }

        // Catch up cleanly after returning from another tab or long sleep.
        if (seq - self.chart_scroll_head) > 2.25 || self.chart_scroll_head > seq {
            self.chart_scroll_head = (seq - 1.0).max(0.0);
            return;
        }

        let interval_secs = (f64::from(self.tick_interval_ms) / 1000.0).max(0.1);
        let base_rate = 1.0 / interval_secs;
        let elapsed_frac = (self.last_tick_at.elapsed().as_secs_f64() / interval_secs).min(1.45);
        // Ideal target lags ~0.5..1.5 ticks behind newest so `scroll_lag` stays centered around 1.0,
        // keeping 1 known off-screen right anchor for C1 Bézier tangents and absorbing +/-450ms jitter.
        let ideal_head = (seq - 1.5 + elapsed_frac).clamp(0.0, seq);
        let error = ideal_head - self.chart_scroll_head;
        let vel = (base_rate * (1.0 + (error * 0.65).clamp(-0.45, 0.55))).max(base_rate * 0.4);
        self.chart_scroll_head =
            (self.chart_scroll_head + vel * dt_secs).clamp((seq - 2.0).max(0.0), seq);
    }

    /// Returns the continuous scroll lag in sample units (`0.0..=2.0`) for `charts.rs`.
    #[must_use]
    pub(crate) fn chart_scroll_lag(&self) -> f32 {
        if self.is_paused
            || self.prefs.eco_charts_1fps
            || !self.last_window_active
            || self.snapshot.sequence <= 1
        {
            return 0.0;
        }
        let seq = self.snapshot.sequence as f64;
        (seq - self.chart_scroll_head).clamp(0.0, 2.0) as f32
    }

    /// Returns the smoothly animated left sidebar width in logical pixels (`48.0..=228.0`).
    #[must_use]
    pub(crate) fn animated_sidebar_width(&self) -> f32 {
        self.sidebar_width_anim.value()
    }

    /// Returns the smoothly animated right Process Inspector openness fraction (`0.0..=1.0`).
    #[must_use]
    pub(crate) fn animated_inspector_fraction(&self) -> f32 {
        self.inspector_anim.value()
    }

    /// Resolves the underlying `ScrollHandle` for any smoothly scrolled panel or list.
    pub(super) fn scroll_base_handle(&self, target: ScrollTarget) -> ScrollHandle {
        match target {
            ScrollTarget::Processes => self.scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::LessDetails => self.less_details_scroll_handle.clone(),
            ScrollTarget::PerfRail => self.perf_rail_scroll_handle.clone(),
            ScrollTarget::PerfDetail => self.perf_detail_scroll_handle.clone(),
            ScrollTarget::AppHistory => self
                .app_history_scroll_handle
                .0
                .borrow()
                .base_handle
                .clone(),
            ScrollTarget::Startup => self.startup_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Users => self.users_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Details => self.details_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Services => self.services_scroll_handle.0.borrow().base_handle.clone(),
            ScrollTarget::Settings => self.settings_scroll_handle.clone(),
            ScrollTarget::Inspector => self.inspector_scroll_handle.clone(),
            ScrollTarget::InspectorList => self
                .inspector_list_scroll_handle
                .0
                .borrow()
                .base_handle
                .clone(),
        }
    }

    /// Smoothly eases discrete mouse-wheel scrolling on any tab or scrollable panel without
    /// double-scrolling, horizontal drift, or bouncing at the top/bottom boundaries.
    pub(crate) fn handle_smooth_wheel(
        &mut self,
        target: ScrollTarget,
        ev: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pixel_delta = ev.delta.pixel_delta(window.line_height());
        let delta_x = f32::from(pixel_delta.x);
        let delta_y = f32::from(pixel_delta.y);

        let idx = target as usize;
        // Shift+Wheel or predominantly horizontal trackpad gestures are horizontal scrolls.
        if ev.modifiers.shift || (delta_x.abs() >= 0.5 && delta_x.abs() > delta_y.abs()) {
            self.smooth_scrolls[idx].active = false;
            if target == ScrollTarget::Processes && ev.modifiers.shift && delta_x.abs() < 0.5 {
                self.scroll_process_table_horizontally(delta_y, cx);
                cx.stop_propagation();
            }
            return;
        }

        // Prevent vertical mouse-wheel events from bubbling into `process-table-hscroll`.
        if target == ScrollTarget::Processes && delta_y.abs() >= 0.5 {
            cx.stop_propagation();
        }

        // Trackpad pixel scrolls are already silky smooth; ease discrete mouse-wheel line steps.
        if !matches!(ev.delta, ScrollDelta::Lines(_)) {
            self.smooth_scrolls[idx].active = false;
            return;
        }
        if !delta_y.is_finite() || delta_y.abs() < 0.5 {
            return;
        }

        let base = self.scroll_base_handle(target);
        let offset = base.offset();
        let max_y = f32::from(base.max_offset().height).max(0.0);

        let state = &mut self.smooth_scrolls[idx];
        let Some((pre_y, target_y)) = compute_smooth_wheel_target(
            state.active,
            state.anim.value(),
            state.anim.to,
            state.last_y,
            delta_y,
            max_y,
        ) else {
            // Already clamped at the top or bottom boundary (or list doesn't overflow) —
            // keep native clamped offset without bouncing.
            state.active = false;
            state.last_y = f32::from(offset.y).clamp(-max_y, 0.0);
            return;
        };

        base.set_offset(point(offset.x, px(pre_y)));
        state.last_written_y = pre_y;
        state.anim = ScalarAnim::between(pre_y, target_y, 130.0);
        state.active = true;
        // NOTE: Never call `window.request_animation_frame()` here! In GPUI 0.2.2,
        // `request_animation_frame()` calls `window.current_view()`, which panics outside
        // `request_layout`/`prepaint`/`paint` (debug_assert in debug, Option::unwrap in release).
        // `cx.notify()` schedules `RustMgrApp::render`, which safely drives subsequent frames.
        cx.notify();
    }

    /// Translates `Shift + Wheel` on the Processes table into clamped horizontal scrolling
    /// while `restrict_scroll_to_axis` blocks accidental horizontal drift on vertical wheel ticks.
    pub(crate) fn scroll_process_table_horizontally(
        &mut self,
        delta_x: f32,
        cx: &mut Context<Self>,
    ) {
        if !delta_x.is_finite() || delta_x.abs() < 0.5 {
            return;
        }
        let max_x = f32::from(self.table_hscroll_handle.max_offset().width).max(0.0);
        if max_x <= 0.5 {
            return;
        }
        let cur = self.table_hscroll_handle.offset();
        let next_x = (f32::from(cur.x) + delta_x).clamp(-max_x, 0.0);
        if (next_x - f32::from(cur.x)).abs() >= 0.5 {
            self.table_hscroll_handle
                .set_offset(point(px(next_x), cur.y));
            cx.notify();
        }
    }

    /// Cancels any active smooth-wheel tween and resets the given scroll container back to top.
    pub(crate) fn reset_scroll_to_top(&mut self, target: ScrollTarget) {
        let state = &mut self.smooth_scrolls[target as usize];
        state.active = false;
        state.last_y = 0.0;
        state.last_written_y = 0.0;
        let base = self.scroll_base_handle(target);
        let offset = base.offset();
        base.set_offset(point(offset.x, px(0.0)));
        if target == ScrollTarget::Processes {
            self.scroll_handle
                .scroll_to_item(0, gpui::ScrollStrategy::Top);
        } else if target == ScrollTarget::InspectorList {
            self.inspector_list_scroll_handle
                .scroll_to_item(0, gpui::ScrollStrategy::Top);
        }
    }

    /// Cancels any active smooth-wheel tween and resets the Processes table scroll position to top.
    pub(super) fn reset_process_scroll_to_top(&mut self) {
        self.reset_scroll_to_top(ScrollTarget::Processes);
    }

    /// Cancels all active smooth-wheel tweens (e.g., when switching tabs or toggling Less Details).
    pub(super) fn cancel_all_smooth_scrolls(&mut self) {
        for state in &mut self.smooth_scrolls {
            state.active = false;
        }
    }
}

/// Computes the `(start_y, target_y)` pair for a discrete smooth mouse-wheel tween,
/// returning `None` when the list does not overflow or the scroll is already clamped
/// at the top/bottom boundary.
pub(crate) fn compute_smooth_wheel_target(
    active: bool,
    anim_cur: f32,
    anim_to: f32,
    last_y: f32,
    delta_y: f32,
    max_y: f32,
) -> Option<(f32, f32)> {
    if !max_y.is_finite() || max_y <= 0.5 || !delta_y.is_finite() || delta_y.abs() < 0.5 {
        return None;
    }

    let pre_y = if active && anim_cur.is_finite() {
        anim_cur.clamp(-max_y, 0.0)
    } else if last_y.is_finite() {
        last_y.clamp(-max_y, 0.0)
    } else {
        0.0
    };
    let target_base = if active && anim_to.is_finite() {
        anim_to.clamp(-max_y, 0.0)
    } else {
        pre_y
    };
    let target_y = (target_base + delta_y).clamp(-max_y, 0.0);

    if (target_y - pre_y).abs() < 0.5 {
        return None;
    }

    Some((pre_y, target_y))
}
