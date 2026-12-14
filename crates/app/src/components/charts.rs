//! Hardware-accelerated smooth cubic-spline telemetry charts and sparklines rendered
//! via GPUI `canvas` + `PathBuilder`, featuring continuous C1-smooth horizontal oscilloscope
//! scrolling (zero tick snap-back) and instant zero-lag interactive hover crosshairs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use gpui::{
    App, Bounds, ContentMask, Hsla, IntoElement, MouseMoveEvent, PathBuilder, Pixels, Point,
    Window, canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use smallvec::SmallVec;

/// Optional value formatter enabling interactive hover crosshair inspection on main charts.
pub type ChartValueFormatter = Arc<dyn Fn(f32) -> String + Send + Sync>;

/// Configuration for a full-size live telemetry area chart.
#[derive(Clone)]
pub struct ChartConfig {
    /// Primary chronological samples (oldest -> newest). Typically `visible_slots + 2` long
    /// so both off-edge Bézier anchors are known for C1-continuous oscilloscope scrolling.
    pub primary: Arc<[f32]>,
    /// Optional secondary overlay series (same timeline, e.g. network upload).
    pub secondary: Option<Arc<[f32]>>,
    /// Number of visible time slots across the chart width (typically 60).
    pub capacity: usize,
    /// Upper Y-axis bound (e.g. `100.0` for percentages, or auto-scaled ceiling for throughput).
    pub max_value: f32,
    /// Continuous phase-locked lag in sample units (`0.0..=2.0`, `0.0` when paused).
    /// When a new sample arrives (`len`/`sequence` +1), `scroll_lag` increases by `+1.0`
    /// simultaneously so every existing point's X coordinate is mathematically unchanged (zero jump!).
    pub scroll_lag: f32,
    pub primary_color: Hsla,
    pub secondary_color: Hsla,
    pub grid_color: Hsla,
    pub border_color: Hsla,
    pub bg_color: Hsla,
    pub crosshair_color: Hsla,
    pub tooltip_bg: Hsla,
    pub tooltip_fg: Hsla,
    pub stroke_width: f32,
    pub show_grid: bool,
    pub dashed_grid: bool,
    pub smooth: bool,
    pub radius: Pixels,
    /// Optional hover value formatter, poll interval in ms, and localized `"now"` label.
    pub hover_format: Option<(ChartValueFormatter, u64, &'static str)>,
}

/// Computes a clean auto-scaled ceiling for throughput charts (Disk/Network).
#[must_use]
pub fn auto_scale_max(primary: &[f32], secondary: Option<&[f32]>, floor: f32) -> f32 {
    let mut peak = floor.max(1.0);
    for &v in primary {
        if v.is_finite() && v > peak {
            peak = v;
        }
    }
    if let Some(sec) = secondary {
        for &v in sec {
            if v.is_finite() && v > peak {
                peak = v;
            }
        }
    }
    peak * 1.15
}

/// Maps a chronological sample sequence into screen-space points inside `bounds` with
/// phase-locked C1-continuous horizontal oscilloscope scrolling:
/// - `scroll_lag` measures how many sample intervals the right edge (`x = right`) trails behind
///   the newest sample (`samples.last()`).
/// - When a new sample arrives, `dist_from_newest` for every existing sample increments by `+1.0`
///   at the exact instant `scroll_lag` increments by `+1.0`, so `dist_from_newest - scroll_lag`
///   is **strictly invariant** across early, on-time, or late OS telemetry ticks (zero snap-back!).
#[must_use]
pub fn project_series_scrolling(
    samples: &[f32],
    visible_slots: usize,
    max_value: f32,
    scroll_lag: f32,
    bounds: Bounds<Pixels>,
) -> SmallVec<[Point<Pixels>; 64]> {
    let mut pts = SmallVec::new();
    if samples.is_empty() {
        return pts;
    }
    let slots = visible_slots.max(2);
    let max_val = if max_value.is_finite() && max_value > 0.0 {
        max_value
    } else {
        100.0
    };
    let pad_x = 1.5_f32;
    let pad_y = 3.0_f32;
    let w = (f32::from(bounds.size.width) - pad_x * 2.0).max(1.0);
    let h = (f32::from(bounds.size.height) - pad_y * 2.0).max(1.0);
    let right = f32::from(bounds.origin.x) + f32::from(bounds.size.width) - pad_x;
    let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - pad_y;

    let step_x = w / (slots - 1) as f32;
    // Keep up to `slots + 2` samples so both entering right-edge and exiting left-edge
    // cubic Bézier tangents have off-screen neighbor points clipped cleanly by `ContentMask`.
    let keep = (slots + 2).min(samples.len());
    let slice = &samples[samples.len().saturating_sub(keep)..];
    let n = slice.len();
    let max_lag = (n.saturating_sub(1) as f32).min(2.0);
    let shift = scroll_lag.clamp(0.0, max_lag);

    pts.reserve(n);
    for (i, &raw) in slice.iter().enumerate() {
        let v = if raw.is_finite() {
            raw.clamp(0.0, max_val)
        } else {
            0.0
        };
        let norm = (v / max_val).clamp(0.0, 1.0);
        let dist_from_newest = (n - 1 - i) as f32;
        let x = right - (dist_from_newest - shift) * step_x;
        let y = bottom - norm * h;
        pts.push(point(px(x), px(y)));
    }
    pts
}

/// Computes Fritsch-Carlson monotonicity-clamped vertical control offsets `(dy1, dy2)` for
/// segment `i -> i+1`, shared by both curve painting and hover crosshair dot evaluation.
#[inline]
fn segment_clamped_tangents(pts: &[Point<Pixels>], i: usize) -> (f32, f32) {
    let n = pts.len();
    let p0 = pts[i.saturating_sub(1)];
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p3 = pts[(i + 2).min(n - 1)];

    let y1 = f32::from(p1.y);
    let y2 = f32::from(p2.y);

    let mut dy1 = (y2 - f32::from(p0.y)) / 6.0;
    let mut dy2 = (f32::from(p3.y) - y1) / 6.0;
    let seg_dy = y2 - y1;
    if seg_dy.abs() < 0.01 {
        dy1 = 0.0;
        dy2 = 0.0;
    } else {
        if dy1 * seg_dy < 0.0 {
            dy1 = 0.0;
        }
        if dy2 * seg_dy < 0.0 {
            dy2 = 0.0;
        }
        let max_dy = seg_dy.abs() * 0.5;
        dy1 = dy1.clamp(-max_dy, max_dy);
        dy2 = dy2.clamp(-max_dy, max_dy);
    }
    (dy1, dy2)
}

/// Appends monotonicity-clamped Catmull-Rom cubic Bézier segments through `pts`
/// so curves remain silky-smooth and never overshoot outside `[min_y, max_y]`.
///
/// For polyline sparklines (`smooth == false`), interior horizontally-collinear vertices
/// (e.g. flat 0% idle disks or constant RAM curves) are skipped so Lyon tessellates a
/// 2-vertex segment instead of 60 redundant segments with pixel-identical output.
fn append_smooth_segments(
    builder: &mut PathBuilder,
    pts: &[Point<Pixels>],
    min_y: f32,
    max_y: f32,
    smooth: bool,
) {
    if pts.len() < 2 {
        return;
    }
    if !smooth || pts.len() == 2 {
        let last = pts.len() - 1;
        let mut last_emitted_y = f32::from(pts[0].y);
        for i in 1..last {
            let y = f32::from(pts[i].y);
            let next_y = f32::from(pts[i + 1].y);
            if (y - last_emitted_y).abs() < 0.25 && (next_y - y).abs() < 0.25 {
                continue;
            }
            builder.line_to(pts[i]);
            last_emitted_y = y;
        }
        builder.line_to(pts[last]);
        return;
    }

    let n = pts.len();
    for i in 0..(n - 1) {
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let x1 = f32::from(p1.x);
        let y1 = f32::from(p1.y);
        let x2 = f32::from(p2.x);
        let y2 = f32::from(p2.y);
        let (dy1, dy2) = segment_clamped_tangents(pts, i);

        let dx = (x2 - x1) / 3.0;
        let c1 = point(px(x1 + dx), px((y1 + dy1).clamp(min_y, max_y)));
        let c2 = point(px(x2 - dx), px((y2 - dy2).clamp(min_y, max_y)));
        builder.cubic_bezier_to(p2, c1, c2);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_series(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pts: &[Point<Pixels>],
    color: Hsla,
    stroke_width: f32,
    fill_alpha_top: f32,
    dashed: bool,
    smooth: bool,
) {
    if pts.is_empty() {
        return;
    }

    let min_y = f32::from(bounds.origin.y) + 2.0;
    let max_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 2.0;
    let bottom_y = px(f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 1.0);

    let single_seg: [Point<Pixels>; 2];
    let effective_pts: &[Point<Pixels>] = if pts.len() == 1 {
        let p = pts[0];
        single_seg = [
            point(
                px((f32::from(p.x) - 6.0).max(f32::from(bounds.origin.x))),
                p.y,
            ),
            p,
        ];
        &single_seg
    } else {
        pts
    };

    if fill_alpha_top > 0.001 {
        let mut fill_builder = PathBuilder::fill();
        fill_builder.move_to(point(effective_pts[0].x, bottom_y));
        fill_builder.line_to(effective_pts[0]);
        append_smooth_segments(&mut fill_builder, effective_pts, min_y, max_y, smooth);
        fill_builder.line_to(point(effective_pts[effective_pts.len() - 1].x, bottom_y));
        fill_builder.close();
        if let Ok(path) = fill_builder.build() {
            let gradient = linear_gradient(
                180.0,
                linear_color_stop(color.alpha(fill_alpha_top), 0.0),
                linear_color_stop(color.alpha(0.01), 1.0),
            );
            window.paint_path(path, gradient);
        }
    }

    let mut stroke_builder = PathBuilder::stroke(px(stroke_width));
    if dashed {
        stroke_builder = stroke_builder.dash_array(&[px(5.0), px(4.0)]);
    }
    stroke_builder.move_to(effective_pts[0]);
    append_smooth_segments(&mut stroke_builder, effective_pts, min_y, max_y, smooth);
    if let Ok(path) = stroke_builder.build() {
        window.paint_path(path, color);
    }
}

/// Evaluates `(screen_point, sample_value, samples_ago)` smoothly at horizontal cursor `mx`,
/// matching the exact Fritsch-Carlson cubic Bézier curve and measuring `samples_ago` from the
/// visible right edge (`x = right`) so hovering the right edge always reports `"now"`.
fn sample_at_cursor(
    mx: f32,
    bounds: Bounds<Pixels>,
    visible_slots: usize,
    pts: &[Point<Pixels>],
    samples: &[f32],
    smooth: bool,
) -> Option<(Point<Pixels>, f32, f32)> {
    if pts.is_empty() {
        return None;
    }
    let pad_x = 1.5_f32;
    let min_y = f32::from(bounds.origin.y) + 2.0;
    let max_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 2.0;
    let left = f32::from(bounds.origin.x) + pad_x;
    let right = f32::from(bounds.origin.x) + f32::from(bounds.size.width) - pad_x;
    let step_x = ((right - left).max(1.0)) / (visible_slots.max(2) - 1) as f32;

    let slice_start = samples.len().saturating_sub(pts.len());
    let first_x = f32::from(pts[0].x).max(left);
    let last_x = f32::from(pts[pts.len() - 1].x).min(right);
    if last_x < first_x || mx < first_x - 24.0 || mx > last_x + 24.0 {
        return None;
    }
    let clamped_x = mx.clamp(first_x, last_x);

    if pts.len() == 1 {
        let v = samples.get(slice_start).copied().unwrap_or(0.0);
        return Some((pts[0], v, ((right - clamped_x) / step_x).max(0.0)));
    }

    // Find segment containing `clamped_x`.
    let mut seg = pts.len() - 2;
    for i in 0..(pts.len() - 1) {
        if clamped_x <= f32::from(pts[i + 1].x) {
            seg = i;
            break;
        }
    }
    let x0 = f32::from(pts[seg].x);
    let x1 = f32::from(pts[seg + 1].x);
    let y0 = f32::from(pts[seg].y);
    let y1 = f32::from(pts[seg + 1].y);
    let u = if (x1 - x0).abs() > 1e-4 {
        ((clamped_x - x0) / (x1 - x0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y = if smooth && pts.len() > 2 {
        // Because x control points are uniformly spaced at x0 + dx/3 and x1 - dx/3,
        // the cubic Bézier's x(t) is strictly linear: x(u) = x0 + u * (x1 - x0)!
        let (dy1, dy2) = segment_clamped_tangents(pts, seg);
        let cy1 = (y0 + dy1).clamp(min_y, max_y);
        let cy2 = (y1 - dy2).clamp(min_y, max_y);
        let inv = 1.0 - u;
        (inv * inv * inv * y0
            + 3.0 * inv * inv * u * cy1
            + 3.0 * inv * u * u * cy2
            + u * u * u * y1)
            .clamp(min_y, max_y)
    } else {
        y0 + (y1 - y0) * u
    };
    let v0 = samples.get(slice_start + seg).copied().unwrap_or(0.0);
    let v1 = samples.get(slice_start + seg + 1).copied().unwrap_or(v0);
    let val = v0 + (v1 - v0) * u;
    let ago = ((right - clamped_x) / step_x).max(0.0);
    Some((point(px(clamped_x), px(y)), val, ago))
}

static HOVER_EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_HOVER_REFRESH_MS: AtomicU64 = AtomicU64::new(0);
const HOVER_MIN_REFRESH_INTERVAL_MS: u64 = 16;

fn hover_clock_ms() -> u64 {
    let epoch = HOVER_EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_millis() as u64
}

fn mark_hover_refresh_now() {
    LAST_HOVER_REFRESH_MS.store(hover_clock_ms(), Ordering::Relaxed);
}

#[must_use]
fn should_refresh_hover_crosshair(
    was_inside: bool,
    now_inside: bool,
    prev_x: f32,
    next_x: f32,
    elapsed_ms: u64,
    min_interval_ms: u64,
) -> bool {
    if now_inside != was_inside {
        return true;
    }
    now_inside && (next_x - prev_x).abs() >= 1.0 && elapsed_ms >= min_interval_ms
}

#[allow(clippy::too_many_arguments)]
fn paint_hover_crosshair(
    window: &mut Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    primary_samples: &[f32],
    primary_pts: &[Point<Pixels>],
    secondary_samples: Option<&[f32]>,
    secondary_pts: Option<&[Point<Pixels>]>,
    config: &ChartConfig,
) {
    let Some((ref fmt, poll_ms, now_label)) = config.hover_format else {
        return;
    };
    if primary_pts.is_empty() {
        return;
    }
    let mouse = window.mouse_position();
    let is_inside = bounds.contains(&mouse);
    let last_mx = f32::from(mouse.x);

    // Track cursor hover at ~60 FPS with a 1px horizontal deadband so high-polling mice
    // and 165Hz+ monitors don't spam redundant full-chart MSAA redraws.
    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, _| {
        if !phase.bubble() {
            return;
        }
        let now_inside = bounds.contains(&ev.position);
        let next_mx = f32::from(ev.position.x);
        if now_inside != is_inside {
            mark_hover_refresh_now();
            window.refresh();
            return;
        }
        let now_ms = hover_clock_ms();
        let prev_ms = LAST_HOVER_REFRESH_MS.load(Ordering::Relaxed);
        let elapsed_ms = now_ms.saturating_sub(prev_ms);
        if should_refresh_hover_crosshair(
            is_inside,
            now_inside,
            last_mx,
            next_mx,
            elapsed_ms,
            HOVER_MIN_REFRESH_INTERVAL_MS,
        ) && LAST_HOVER_REFRESH_MS
            .compare_exchange(prev_ms, now_ms, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            window.refresh();
        }
    });

    if !is_inside {
        return;
    }

    let mx = f32::from(mouse.x);
    let Some((pt, val, samples_ago)) = sample_at_cursor(
        mx,
        bounds,
        config.capacity,
        primary_pts,
        primary_samples,
        config.smooth,
    ) else {
        return;
    };

    let secs_ago = f64::from(samples_ago) * (poll_ms.max(50) as f64 / 1000.0);
    let time_lbl = if secs_ago < 0.35 {
        now_label.to_string()
    } else if poll_ms < 1000 || secs_ago < 10.0 {
        format!("-{secs_ago:.1}s")
    } else {
        format!("-{:.0}s", secs_ago.round())
    };
    let label = format!("{}  ·  {}", fmt(val), time_lbl);

    // Vertical hairline guide at exact cursor X (fast quad — zero path tessellation)
    window.paint_quad(fill(
        Bounds::new(
            point(px(f32::from(pt.x).round()), bounds.origin.y),
            size(px(1.0), bounds.size.height),
        ),
        config.crosshair_color,
    ));

    // Highlight dot on primary curve
    let dot_r = px(3.5);
    window.paint_quad(
        fill(
            Bounds::new(
                point(pt.x - dot_r, pt.y - dot_r),
                size(dot_r * 2.0, dot_r * 2.0),
            ),
            config.primary_color,
        )
        .corner_radii(dot_r),
    );

    if let (Some(sec_pts), Some(sec_samples)) = (secondary_pts, secondary_samples)
        && let Some((spt, _, _)) = sample_at_cursor(
            mx,
            bounds,
            config.capacity,
            sec_pts,
            sec_samples,
            config.smooth,
        )
    {
        window.paint_quad(
            fill(
                Bounds::new(
                    point(spt.x - dot_r, spt.y - dot_r),
                    size(dot_r * 2.0, dot_r * 2.0),
                ),
                config.secondary_color,
            )
            .corner_radii(dot_r),
        );
    }

    // Compact readout pill anchored safely inside chart bounds
    let text_style = window.text_style();
    let run = gpui::TextRun {
        len: label.len(),
        font: text_style.font(),
        color: config.tooltip_fg,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = px(11.0);
    let shaped = window
        .text_system()
        .shape_line(label.into(), font_size, &[run], None);
    let pad_x = px(8.0);
    let pad_y = px(4.0);
    let pill_w = shaped.width + pad_x * 2.0;
    let pill_h = font_size + pad_y * 2.0 + px(2.0);
    let max_x = bounds.origin.x + bounds.size.width - pill_w - px(6.0);
    let min_x = bounds.origin.x + px(6.0);
    let pill_x = if pt.x + px(10.0) <= max_x {
        (pt.x + px(10.0)).max(min_x)
    } else {
        (pt.x - pill_w - px(10.0)).clamp(min_x, max_x.max(min_x))
    };
    let pill_y = bounds.origin.y + px(8.0);

    window.paint_quad(
        fill(
            Bounds::new(point(pill_x, pill_y), size(pill_w, pill_h)),
            config.tooltip_bg,
        )
        .corner_radii(px(5.0))
        .border_widths(px(1.0))
        .border_color(config.border_color),
    );
    let _ = shaped.paint(
        point(pill_x + pad_x, pill_y + pad_y),
        font_size + px(2.0),
        window,
        cx,
    );
}

/// Renders a GPU-accelerated live rolling area chart filling its parent container.
pub fn area_chart(config: ChartConfig) -> impl IntoElement {
    let radius = config.radius;
    let bg = config.bg_color;
    let border = config.border_color;

    div()
        .size_full()
        .rounded(radius)
        .bg(bg)
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if bounds.size.width <= px(4.0) || bounds.size.height <= px(4.0) {
                        return;
                    }

                    // Clip all curves cleanly to inner chart bounds during smooth horizontal scroll.
                    let clip_bounds = Bounds {
                        origin: point(bounds.origin.x + px(1.0), bounds.origin.y + px(1.0)),
                        size: size(
                            (bounds.size.width - px(2.0)).max(px(1.0)),
                            (bounds.size.height - px(2.0)).max(px(1.0)),
                        ),
                    };

                    if config.show_grid {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let bw = f32::from(bounds.size.width);
                        let bh = f32::from(bounds.size.height);
                        if config.dashed_grid {
                            let mut grid =
                                PathBuilder::stroke(px(1.0)).dash_array(&[px(3.0), px(4.0)]);
                            for frac in [0.25_f32, 0.5, 0.75] {
                                let y = px(oy + bh * frac);
                                grid.move_to(point(bounds.origin.x, y));
                                grid.line_to(point(px(ox + bw), y));
                            }
                            for step in 1..6 {
                                let x = px(ox + bw * (step as f32 / 6.0));
                                grid.move_to(point(x, bounds.origin.y));
                                grid.line_to(point(x, px(oy + bh)));
                            }
                            if let Ok(path) = grid.build() {
                                window.paint_path(path, config.grid_color);
                            }
                        } else {
                            // Fast instanced quad hairlines avoid Lyon tessellation and an
                            // extra intermediate MSAA render pass on every frame.
                            for frac in [0.25_f32, 0.5, 0.75] {
                                let y = px((oy + bh * frac).round());
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(bounds.origin.x, y),
                                        size(bounds.size.width, px(1.0)),
                                    ),
                                    config.grid_color,
                                ));
                            }
                            for step in 1..6 {
                                let x = px((ox + bw * (step as f32 / 6.0)).round());
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(x, bounds.origin.y),
                                        size(px(1.0), bounds.size.height),
                                    ),
                                    config.grid_color,
                                ));
                            }
                        }
                    }

                    let primary_pts = project_series_scrolling(
                        &config.primary,
                        config.capacity,
                        config.max_value,
                        config.scroll_lag,
                        bounds,
                    );

                    let sec_pts_opt = config.secondary.as_ref().map(|sec| {
                        project_series_scrolling(
                            sec,
                            config.capacity,
                            config.max_value,
                            config.scroll_lag,
                            bounds,
                        )
                    });

                    window.with_content_mask(
                        Some(ContentMask {
                            bounds: clip_bounds,
                        }),
                        |window| {
                            paint_series(
                                window,
                                bounds,
                                &primary_pts,
                                config.primary_color,
                                config.stroke_width,
                                0.22,
                                false,
                                config.smooth,
                            );
                            if let Some(ref sec_pts) = sec_pts_opt {
                                paint_series(
                                    window,
                                    bounds,
                                    sec_pts,
                                    config.secondary_color,
                                    (config.stroke_width * 0.85).max(1.2),
                                    0.12,
                                    true,
                                    config.smooth,
                                );
                            }
                        },
                    );

                    paint_hover_crosshair(
                        window,
                        cx,
                        bounds,
                        &config.primary,
                        &primary_pts,
                        config.secondary.as_deref(),
                        sec_pts_opt.as_deref(),
                        &config,
                    );
                },
            )
            .size_full(),
        )
}

/// Renders a compact polyline sparkline for resource rail items and per-core CPU tiles.
///
/// Uses straight segments (`smooth: false`) because adjacent samples are ~1px apart in compact
/// sparklines, eliminating expensive per-frame cubic Bézier tessellation with identical fidelity.
#[allow(clippy::too_many_arguments)]
pub fn sparkline(
    samples: Arc<[f32]>,
    capacity: usize,
    max_value: f32,
    scroll_lag: f32,
    color: Hsla,
    bg: Hsla,
    border: Hsla,
    radius: Pixels,
) -> impl IntoElement {
    area_chart(ChartConfig {
        primary: samples,
        secondary: None,
        capacity,
        max_value,
        scroll_lag,
        primary_color: color,
        secondary_color: color,
        grid_color: border,
        border_color: border,
        bg_color: bg,
        crosshair_color: border,
        tooltip_bg: bg,
        tooltip_fg: color,
        stroke_width: 1.5,
        show_grid: false,
        dashed_grid: false,
        smooth: false,
        radius,
        hover_format: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_scale_respects_floor_and_handles_non_finite_values() {
        assert!((auto_scale_max(&[], None, 1024.0) - 1024.0 * 1.15).abs() < 0.01);
        let scaled = auto_scale_max(
            &[f32::NAN, 100.0, f32::INFINITY],
            Some(&[500.0, -20.0]),
            64.0,
        );
        assert!((scaled - 500.0 * 1.15).abs() < 0.01);
    }

    #[test]
    fn continuous_scrolling_has_zero_jump_across_early_ontime_and_late_ticks() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(100.0), px(50.0)),
        };
        // Test across ALL jitter cases: on-time (lag 0.0->1.0), early (lag 0.45->1.45),
        // and very early (lag 0.85->1.85). Every existing sample must stay at the EXACT pixel!
        for pre_lag in [0.0_f32, 0.25, 0.45, 0.85] {
            let before =
                project_series_scrolling(&[10.0, 20.0, 40.0, 50.0], 10, 100.0, pre_lag, bounds);
            let after = project_series_scrolling(
                &[10.0, 20.0, 40.0, 50.0, 60.0],
                10,
                100.0,
                pre_lag + 1.0,
                bounds,
            );
            for i in 0..before.len() {
                assert!(
                    (f32::from(before[i].x) - f32::from(after[i].x)).abs() < 0.001,
                    "x jumped at sample {i} for pre_lag={pre_lag}: {} vs {}",
                    f32::from(before[i].x),
                    f32::from(after[i].x)
                );
            }
        }
    }

    #[test]
    fn hover_at_right_edge_reports_now_even_while_scrolling() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(103.0), px(50.0)),
        };
        let samples = vec![10.0, 20.0, 30.0, 40.0, 50.0];
        let pts = project_series_scrolling(&samples, 10, 100.0, 0.75, bounds);
        let right = f32::from(bounds.origin.x) + f32::from(bounds.size.width) - 1.5;
        let (_pt, _val, ago) =
            sample_at_cursor(right, bounds, 10, &pts, &samples, true).expect("must hit right edge");
        assert!(
            ago < 0.01,
            "right edge should read 'now' (ago~0), got {ago}"
        );
    }

    #[test]
    fn project_series_empty_returns_empty() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(100.0), px(50.0)),
        };
        assert!(project_series_scrolling(&[], 60, 100.0, 0.0, bounds).is_empty());
    }

    #[test]
    fn hover_crosshair_refresh_filters_subpixel_and_burst_moves() {
        // Entering or leaving chart always refreshes immediately regardless of interval/deadband.
        assert!(should_refresh_hover_crosshair(
            false, true, 100.0, 100.0, 0, 16
        ));
        assert!(should_refresh_hover_crosshair(
            true, false, 100.0, 100.0, 0, 16
        ));
        // Outside cursor moves never trigger chart repaints.
        assert!(!should_refresh_hover_crosshair(
            false, false, 100.0, 150.0, 100, 16
        ));
        // Inside vertical-only / sub-pixel horizontal jitter never triggers redundant repaints.
        assert!(!should_refresh_hover_crosshair(
            true, true, 100.0, 100.4, 50, 16
        ));
        // Inside >= 1px horizontal move is paced to min_interval_ms.
        assert!(!should_refresh_hover_crosshair(
            true, true, 100.0, 102.0, 8, 16
        ));
        assert!(should_refresh_hover_crosshair(
            true, true, 100.0, 101.0, 16, 16
        ));
    }
}
