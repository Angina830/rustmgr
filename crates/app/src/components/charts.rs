//! Hardware-accelerated smooth cubic-spline telemetry charts and sparklines rendered
//! via GPUI `canvas` + `PathBuilder`, featuring continuous C1-smooth horizontal oscilloscope
//! scrolling (zero tick snap-back) and instant zero-lag interactive hover crosshairs.

use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Hsla, IntoElement, MouseMoveEvent, PathBuilder, Pixels, Point,
    Window, canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};

/// Optional value formatter enabling interactive hover crosshair inspection on main charts.
pub type ChartValueFormatter = Arc<dyn Fn(f32) -> String + Send + Sync>;

/// Configuration for a full-size live telemetry area chart.
#[derive(Clone)]
pub struct ChartConfig {
    /// Primary chronological samples (oldest -> newest). Typically `visible_slots + 1` long
    /// so the newest point glides in smoothly from the right edge without snapping.
    pub primary: Vec<f32>,
    /// Optional secondary overlay series (same timeline, e.g. network upload).
    pub secondary: Option<Vec<f32>>,
    /// Number of visible time slots across the chart width (typically 60).
    pub capacity: usize,
    /// Upper Y-axis bound (e.g. `100.0` for percentages, or auto-scaled ceiling for throughput).
    pub max_value: f32,
    /// Linear scroll progress `0.0..=1.0` across the active poll interval (`1.0` when paused).
    pub transition_t: f32,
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
/// continuous horizontal conveyor scrolling:
/// - At `t = 0.0` (immediately when a new sample arrives), the previous newest sample sits at
///   `x = right` — the EXACT pixel where it finished at `t = 1.0` of the previous tick (zero jump!).
/// - As `t` progresses `0.0 -> 1.0`, every point glides smoothly leftward by `t * step_x` while
///   the incoming newest sample glides smoothly from `right + step_x` to `right`.
#[must_use]
pub fn project_series_scrolling(
    samples: &[f32],
    visible_slots: usize,
    max_value: f32,
    transition_t: f32,
    bounds: Bounds<Pixels>,
) -> Vec<Point<Pixels>> {
    if samples.is_empty() {
        return Vec::new();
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
    let t = transition_t.clamp(0.0, 1.0);
    // Keep up to `slots + 1` samples so both the entering right edge and exiting left edge
    // have smooth off-edge anchors clipped cleanly by `ContentMask`.
    let keep = (slots + 1).min(samples.len());
    let slice = &samples[samples.len().saturating_sub(keep)..];
    let n = slice.len();
    let shift = if n >= 2 { 1.0 - t } else { 0.0 };

    let mut pts = Vec::with_capacity(n);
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

/// Appends monotonicity-clamped Catmull-Rom cubic Bézier segments through `pts`
/// so curves remain silky-smooth and never overshoot outside `[min_y, max_y]`.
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
        for &pt in &pts[1..] {
            builder.line_to(pt);
        }
        return;
    }

    let n = pts.len();
    for i in 0..(n - 1) {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts[(i + 2).min(n - 1)];

        let x1 = f32::from(p1.x);
        let y1 = f32::from(p1.y);
        let x2 = f32::from(p2.x);
        let y2 = f32::from(p2.y);

        // Fritsch-Carlson style clamped tangents prevent vertical overshoot past 0% / 100%.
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

    let effective_pts: Vec<Point<Pixels>> = if pts.len() == 1 {
        let p = pts[0];
        vec![
            point(
                px((f32::from(p.x) - 6.0).max(f32::from(bounds.origin.x))),
                p.y,
            ),
            p,
        ]
    } else {
        pts.to_vec()
    };

    if fill_alpha_top > 0.001 {
        let mut fill_builder = PathBuilder::fill();
        fill_builder.move_to(point(effective_pts[0].x, bottom_y));
        fill_builder.line_to(effective_pts[0]);
        append_smooth_segments(&mut fill_builder, &effective_pts, min_y, max_y, smooth);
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
    append_smooth_segments(&mut stroke_builder, &effective_pts, min_y, max_y, smooth);
    if let Ok(path) = stroke_builder.build() {
        window.paint_path(path, color);
    }
}

/// Interpolates `(y, sample_value, samples_ago)` smoothly at horizontal cursor coordinate `mx`.
fn sample_at_cursor(
    mx: f32,
    pts: &[Point<Pixels>],
    samples: &[f32],
) -> Option<(Point<Pixels>, f32, f32)> {
    if pts.is_empty() {
        return None;
    }
    let slice_start = samples.len().saturating_sub(pts.len());
    let first_x = f32::from(pts[0].x);
    let last_x = f32::from(pts[pts.len() - 1].x);
    if mx < first_x - 24.0 || mx > last_x + 24.0 {
        return None;
    }
    let clamped_x = mx.clamp(first_x, last_x);

    if pts.len() == 1 {
        let v = samples.get(slice_start).copied().unwrap_or(0.0);
        return Some((pts[0], v, 0.0));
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
    let frac = if (x1 - x0).abs() > 1e-4 {
        ((clamped_x - x0) / (x1 - x0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y = y0 + (y1 - y0) * frac;
    let v0 = samples.get(slice_start + seg).copied().unwrap_or(0.0);
    let v1 = samples.get(slice_start + seg + 1).copied().unwrap_or(v0);
    let val = v0 + (v1 - v0) * frac;
    let ago = ((pts.len() - 1) as f32 - (seg as f32 + frac)).max(0.0);
    Some((point(px(clamped_x), px(y)), val, ago))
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

    // Register an instant per-frame mouse-move listener so crosshair tracking runs at full
    // display refresh rate even between 1-second telemetry ticks or while paused!
    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, _| {
        if phase.bubble() && (bounds.contains(&ev.position) || is_inside) {
            window.refresh();
        }
    });

    if !is_inside {
        return;
    }

    let mx = f32::from(mouse.x);
    let Some((pt, val, samples_ago)) = sample_at_cursor(mx, primary_pts, primary_samples) else {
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

    // Vertical hairline guide at exact cursor X
    let mut guide = PathBuilder::stroke(px(1.0));
    guide.move_to(point(pt.x, bounds.origin.y));
    guide.line_to(point(pt.x, bounds.origin.y + bounds.size.height));
    if let Ok(path) = guide.build() {
        window.paint_path(path, config.crosshair_color);
    }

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
        && let Some((spt, _, _)) = sample_at_cursor(mx, sec_pts, sec_samples)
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
                        let mut grid = PathBuilder::stroke(px(1.0));
                        if config.dashed_grid {
                            grid = grid.dash_array(&[px(3.0), px(4.0)]);
                        }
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
                    }

                    let primary_pts = project_series_scrolling(
                        &config.primary,
                        config.capacity,
                        config.max_value,
                        config.transition_t,
                        bounds,
                    );

                    let sec_pts_opt = config.secondary.as_ref().map(|sec| {
                        project_series_scrolling(
                            sec,
                            config.capacity,
                            config.max_value,
                            config.transition_t,
                            bounds,
                        )
                    });

                    window.with_content_mask(Some(ContentMask { bounds: clip_bounds }), |window| {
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
                    });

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

/// Renders a compact smooth sparkline for resource rail items and per-core CPU tiles.
#[allow(clippy::too_many_arguments)]
pub fn sparkline(
    samples: Vec<f32>,
    capacity: usize,
    max_value: f32,
    transition_t: f32,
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
        transition_t,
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
        smooth: true,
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
    fn continuous_scrolling_has_zero_jump_across_tick_boundary() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(100.0), px(50.0)),
        };
        // End of tick k (t = 1.0): sample `40.0` is newest at index 2.
        let end_k = project_series_scrolling(&[10.0, 20.0, 40.0], 10, 100.0, 1.0, bounds);
        // Start of tick k+1 (t = 0.0): new sample `60.0` appended; `40.0` is now at index 2.
        let start_k1 =
            project_series_scrolling(&[10.0, 20.0, 40.0, 60.0], 10, 100.0, 0.0, bounds);

        // Every existing sample must remain at the EXACT same X coordinate across the tick boundary!
        assert!((f32::from(end_k[2].x) - f32::from(start_k1[2].x)).abs() < 0.001);
        assert!((f32::from(end_k[1].x) - f32::from(start_k1[1].x)).abs() < 0.001);
        assert!((f32::from(end_k[0].x) - f32::from(start_k1[0].x)).abs() < 0.001);
    }

    #[test]
    fn project_series_empty_returns_empty() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(100.0), px(50.0)),
        };
        assert!(project_series_scrolling(&[], 60, 100.0, 1.0, bounds).is_empty());
    }
}
