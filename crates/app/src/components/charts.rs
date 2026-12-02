//! GPU-accelerated vector area charts and sparklines rendered via GPUI `canvas` + `PathBuilder`.

use gpui::{
    Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Window, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px,
};

/// Configuration for a full-size live telemetry area chart.
#[derive(Clone)]
pub struct ChartConfig {
    /// Primary chronological samples (oldest -> newest).
    pub primary: Vec<f32>,
    /// Optional secondary overlay series (same timeline, e.g. network upload).
    pub secondary: Option<Vec<f32>>,
    /// Capacity of the rolling window (typically 60 samples = 60 seconds).
    pub capacity: usize,
    /// Upper Y-axis bound (e.g. `100.0` for percentages, or auto-scaled max for throughput).
    pub max_value: f32,
    pub primary_color: Hsla,
    pub secondary_color: Hsla,
    pub grid_color: Hsla,
    pub border_color: Hsla,
    pub bg_color: Hsla,
    pub stroke_width: f32,
    pub show_grid: bool,
    pub dashed_grid: bool,
    pub radius: Pixels,
}

/// Computes a clean, human-readable auto-scaled ceiling for throughput charts (e.g. Disk/Network).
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
    // Add 15% headroom so peaks don't clip the top border.
    peak * 1.15
}

/// Maps a right-aligned rolling sample sequence into screen-space points inside `bounds`.
fn project_series(
    samples: &[f32],
    capacity: usize,
    max_value: f32,
    bounds: Bounds<Pixels>,
) -> Vec<Point<Pixels>> {
    let cap = capacity.max(2);
    let max_val = if max_value.is_finite() && max_value > 0.0 {
        max_value
    } else {
        100.0
    };
    let pad_x = 1.0_f32;
    let pad_y = 2.0_f32;
    let w = (f32::from(bounds.size.width) - pad_x * 2.0).max(1.0);
    let h = (f32::from(bounds.size.height) - pad_y * 2.0).max(1.0);
    let left = f32::from(bounds.origin.x) + pad_x;
    let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - pad_y;

    let count = samples.len().min(cap);
    let start_slot = cap.saturating_sub(count);
    let step_x = w / (cap - 1) as f32;

    let mut pts = Vec::with_capacity(count);
    let slice = &samples[samples.len().saturating_sub(count)..];
    for (i, &raw) in slice.iter().enumerate() {
        let v = if raw.is_finite() {
            raw.clamp(0.0, max_val)
        } else {
            0.0
        };
        let norm = (v / max_val).clamp(0.0, 1.0);
        let x = left + ((start_slot + i) as f32) * step_x;
        let y = bottom - norm * h;
        pts.push(point(px(x), px(y)));
    }
    pts
}

fn paint_series(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pts: &[Point<Pixels>],
    color: Hsla,
    stroke_width: f32,
    fill_alpha_top: f32,
    dashed: bool,
) {
    if pts.is_empty() {
        return;
    }

    let bottom_y = px(f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 1.0);

    // If only a single point exists, draw a short horizontal tick on the right edge.
    let effective_pts: Vec<Point<Pixels>> = if pts.len() == 1 {
        let p = pts[0];
        vec![
            point(px((f32::from(p.x) - 6.0).max(f32::from(bounds.origin.x))), p.y),
            p,
        ]
    } else {
        pts.to_vec()
    };

    // Gradient area fill beneath curve.
    if fill_alpha_top > 0.001 {
        let mut fill_builder = PathBuilder::fill();
        fill_builder.move_to(point(effective_pts[0].x, bottom_y));
        for &pt in &effective_pts {
            fill_builder.line_to(pt);
        }
        fill_builder.line_to(point(effective_pts[effective_pts.len() - 1].x, bottom_y));
        fill_builder.close();
        if let Ok(path) = fill_builder.build() {
            let gradient = linear_gradient(
                180.0,
                linear_color_stop(color.alpha(fill_alpha_top), 0.0),
                linear_color_stop(color.alpha(0.02), 1.0),
            );
            window.paint_path(path, gradient);
        }
    }

    // Crisp vector stroke on top.
    let mut stroke_builder = PathBuilder::stroke(px(stroke_width));
    if dashed {
        stroke_builder = stroke_builder.dash_array(&[px(5.0), px(4.0)]);
    }
    stroke_builder.move_to(effective_pts[0]);
    for &pt in &effective_pts[1..] {
        stroke_builder.line_to(pt);
    }
    if let Ok(path) = stroke_builder.build() {
        window.paint_path(path, color);
    }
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
                move |bounds, _, window, _| {
                    if bounds.size.width <= px(4.0) || bounds.size.height <= px(4.0) {
                        return;
                    }

                    // Draw subtle horizontal (25%, 50%, 75%) and vertical (10s intervals) gridlines.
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

                    let primary_pts = project_series(
                        &config.primary,
                        config.capacity,
                        config.max_value,
                        bounds,
                    );
                    paint_series(
                        window,
                        bounds,
                        &primary_pts,
                        config.primary_color,
                        config.stroke_width,
                        0.32,
                        false,
                    );

                    if let Some(sec) = &config.secondary {
                        let sec_pts =
                            project_series(sec, config.capacity, config.max_value, bounds);
                        paint_series(
                            window,
                            bounds,
                            &sec_pts,
                            config.secondary_color,
                            (config.stroke_width * 0.85).max(1.2),
                            0.14,
                            true,
                        );
                    }
                },
            )
            .size_full(),
        )
}

/// Renders a compact sparkline for sidebar resource cards and per-core CPU tiles.
pub fn sparkline(
    samples: Vec<f32>,
    capacity: usize,
    max_value: f32,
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
        primary_color: color,
        secondary_color: color,
        grid_color: border,
        border_color: border,
        bg_color: bg,
        stroke_width: 1.5,
        show_grid: false,
        dashed_grid: false,
        radius,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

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
    fn project_series_right_aligns_and_clamps_within_bounds() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(100.0), px(50.0)),
        };
        let pts = project_series(&[0.0, 50.0, 150.0], 10, 100.0, bounds);
        assert_eq!(pts.len(), 3);
        // Rightmost point sits on right inner edge.
        assert!((f32::from(pts[2].x) - 109.0).abs() < 0.5);
        // Clamped max value sits at top inner edge; 0.0 sits at bottom inner edge.
        assert!((f32::from(pts[2].y) - 22.0).abs() < 0.5);
        assert!((f32::from(pts[0].y) - 68.0).abs() < 0.5);
        assert!(pts[0].x < pts[1].x && pts[1].x < pts[2].x);
    }

    #[test]
    fn project_series_empty_returns_empty() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(100.0), px(50.0)),
        };
        assert!(project_series(&[], 60, 100.0, bounds).is_empty());
    }
}
