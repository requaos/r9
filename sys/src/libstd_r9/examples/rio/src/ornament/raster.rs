//! Common clipped quad rasterization shared by all themes.
//!
//! `push_rect` canonicalizes, clips to the screen and subtracts the owning
//! window's outer rectangle, emitting up to four non-overlapping bands in the
//! deterministic order top, bottom, left, right. `push_tapered_path` strokes a
//! polyline as a deterministic sequence of screen-clipped, exterior-only
//! integer boxes; widths are full stroke thicknesses in pixels.

use r9_desktop_config::Rgba;
use r9_draw::geom::Rectangle;

use super::math::Vec2;
use super::{
    MAX_PATH_POINTS_PER_STROKE, MAX_QUADS_PER_WINDOW, OrnamentOverflow, OrnamentQuad,
};

/// Bounding box of `quads` clipped to `screen`, or `None` if empty/invisible.
pub fn quads_bounds(quads: &[OrnamentQuad], screen: Rectangle) -> Option<Rectangle> {
    let screen = screen.canonical();
    if screen.is_empty() {
        return None;
    }
    let mut acc: Option<Rectangle> = None;
    for q in quads {
        let Some(r) = q.rect.canonical().intersect(screen) else {
            continue;
        };
        acc = Some(match acc {
            None => r,
            Some(a) => Rectangle::from_coords(
                a.min.x.min(r.min.x),
                a.min.y.min(r.min.y),
                a.max.x.max(r.max.x),
                a.max.y.max(r.max.y),
            ),
        });
    }
    acc
}

/// Emits `rect` clipped to `screen` and strictly outside `owner` as ordered,
/// non-overlapping integer quads. Degenerate/empty/off-screen inputs are no-ops.
/// Exceeding `MAX_QUADS_PER_WINDOW` returns `QuadBudget` without modifying `out`.
pub fn push_rect(
    owner: Rectangle,
    screen: Rectangle,
    rect: Rectangle,
    color: Rgba,
    out: &mut Vec<OrnamentQuad>,
) -> Result<(), OrnamentOverflow> {
    let owner = owner.canonical();
    let screen = screen.canonical();
    let rect = rect.canonical();
    if rect.is_empty() || screen.is_empty() {
        return Ok(());
    }
    let Some(r) = rect.intersect(screen) else {
        return Ok(());
    };

    let mut bands: [(i32, i32, i32, i32); 4] = [(0, 0, 0, 0); 4];
    let mut count = 0usize;
    match r.intersect(owner) {
        None => {
            bands[count] = (r.min.x, r.min.y, r.max.x, r.max.y);
            count += 1;
        }
        Some(o) => {
            // Top band, full width.
            if r.min.y < o.min.y {
                bands[count] = (r.min.x, r.min.y, r.max.x, o.min.y);
                count += 1;
            }
            // Bottom band, full width.
            if o.max.y < r.max.y {
                bands[count] = (r.min.x, o.max.y, r.max.x, r.max.y);
                count += 1;
            }
            // Left and right bands across the vertical overlap.
            if r.min.x < o.min.x {
                bands[count] = (r.min.x, o.min.y, o.min.x, o.max.y);
                count += 1;
            }
            if o.max.x < r.max.x {
                bands[count] = (o.max.x, o.min.y, r.max.x, o.max.y);
                count += 1;
            }
        }
    }

    if count == 0 {
        return Ok(());
    }
    let total = out
        .len()
        .checked_add(count)
        .ok_or(OrnamentOverflow::QuadBudget)?;
    if total > MAX_QUADS_PER_WINDOW {
        return Err(OrnamentOverflow::QuadBudget);
    }
    for &(x0, y0, x1, y1) in &bands[..count] {
        if x0 < x1 && y0 < y1 {
            out.push(OrnamentQuad {
                rect: Rectangle::from_coords(x0, y0, x1, y1),
                color,
            });
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn clip_param_to_box(
    px: f64,
    py: f64,
    dx: f64,
    dy: f64,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> Option<(f64, f64)> {
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    for (p, d, lo, hi) in [(px, dx, min_x, max_x), (py, dy, min_y, max_y)] {
        if d.abs() < 1e-12 {
            if p < lo || p > hi {
                return None;
            }
        } else {
            let a = (lo - p) / d;
            let b = (hi - p) / d;
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            t0 = t0.max(a);
            t1 = t1.min(b);
            if t0 > t1 {
                return None;
            }
        }
    }
    let t0 = t0.max(0.0);
    let t1 = t1.min(1.0);
    (t0 < t1).then_some((t0, t1))
}

fn float_box_to_screen(
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    screen: Rectangle,
) -> Option<Rectangle> {
    let sx0 = screen.min.x as f64;
    let sy0 = screen.min.y as f64;
    let sx1 = screen.max.x as f64;
    let sy1 = screen.max.y as f64;
    if x1 <= sx0 || x0 >= sx1 || y1 <= sy0 || y0 >= sy1 {
        return None;
    }
    let cx0 = x0.max(sx0);
    let cx1 = x1.min(sx1);
    let cy0 = y0.max(sy0);
    let cy1 = y1.min(sy1);
    let ix0 = cx0.floor();
    let ix1 = cx1.ceil();
    let iy0 = cy0.floor();
    let iy1 = cy1.ceil();
    if !(ix0 < ix1 && iy0 < iy1) {
        return None;
    }
    let rect = Rectangle::from_coords(ix0 as i32, iy0 as i32, ix1 as i32, iy1 as i32);
    (!rect.is_empty()).then_some(rect)
}

/// Strokes a tapered polyline as deterministic exterior-only integer quads.
///
/// Validation: all point coordinates and widths must be finite; widths must be
/// non-negative and match `points.len()`; at most `MAX_PATH_POINTS_PER_STROKE`
/// points are accepted. Widths are full stroke thicknesses. The path is clipped
/// to the screen including stroke width and then subtracted from `owner`.
/// If the per-window quad budget is exceeded the call returns `QuadBudget` and
/// leaves `out` unchanged (no partial or truncated geometry).
pub fn push_tapered_path(
    owner: Rectangle,
    screen: Rectangle,
    points: &[Vec2],
    widths: &[f32],
    color: Rgba,
    out: &mut Vec<OrnamentQuad>,
) -> Result<(), OrnamentOverflow> {
    let owner = owner.canonical();
    let screen = screen.canonical();
    for p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
    }
    for &w in widths {
        if !w.is_finite() || w < 0.0 {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
    }
    if widths.len() != points.len() {
        return Err(OrnamentOverflow::InvalidGeometry);
    }
    if points.len() > MAX_PATH_POINTS_PER_STROKE {
        return Err(OrnamentOverflow::PointBudget);
    }
    if points.len() < 2 || screen.is_empty() {
        return Ok(());
    }

    let start_len = out.len();
    let result = (|| -> Result<(), OrnamentOverflow> {
        let sx0 = screen.min.x as f64;
        let sy0 = screen.min.y as f64;
        let sx1 = screen.max.x as f64;
        let sy1 = screen.max.y as f64;
        for i in 0..points.len() - 1 {
            let p0 = points[i];
            let p1 = points[i + 1];
            let w0 = widths[i] as f64;
            let w1 = widths[i + 1] as f64;
            if w0 <= 0.0 && w1 <= 0.0 {
                continue;
            }
            let px = p0.x as f64;
            let py = p0.y as f64;
            let dx = p1.x as f64 - px;
            let dy = p1.y as f64 - py;
            let adx = dx.abs();
            let ady = dy.abs();
            let half_max = w0.max(w1) * 0.5;
            let pad = half_max + 1.0;
            let Some((t0, t1)) = clip_param_to_box(
                px,
                py,
                dx,
                dy,
                sx0 - pad,
                sy0 - pad,
                sx1 + pad,
                sy1 + pad,
            ) else {
                continue;
            };
            let step = (half_max * 0.75).max(1.5);
            let steps: u64 = if adx <= 0.25 || ady <= 0.25 {
                1
            } else {
                let span = adx.max(ady) * (t1 - t0);
                ((span / step).ceil() as u64).clamp(1, 256)
            };
            for s in 0..steps {
                let ta = t0 + (t1 - t0) * (s as f64 / steps as f64);
                let tb = t0 + (t1 - t0) * ((s + 1) as f64 / steps as f64);
                let ax = px + dx * ta;
                let ay = py + dy * ta;
                let bx = px + dx * tb;
                let by = py + dy * tb;
                let wa = w0 + (w1 - w0) * ta;
                let wb = w0 + (w1 - w0) * tb;
                let half = wa.max(wb) * 0.5;
                if half <= 0.0 {
                    continue;
                }
                let x0 = ax.min(bx) - half;
                let x1 = ax.max(bx) + half;
                let y0 = ay.min(by) - half;
                let y1 = ay.max(by) + half;
                let Some(rect) = float_box_to_screen(x0, x1, y0, y1, screen) else {
                    continue;
                };
                push_rect(owner, screen, rect, color, out)?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        out.truncate(start_len);
    }
    result
}
