//! The single window geometry policy (design §6 "Geometry and color"):
//! border, optional titlebar, scroll strip, text bounds, publication rect,
//! hit testing and resize limits for any border width.

use r9_draw::geom::{Point, Rectangle};

use crate::desktop::ResizeCorner;
use crate::window::{MIN_WIN_H, MIN_WIN_W, TITLEBAR_PX};

/// Width of the terminal scroll strip; a 1px rule follows it.
pub const SCROLL_W: i32 = 12;
/// Extra grab band beyond the border width.
pub const GRAB_EXTRA: i32 = 3;
/// Classic corner grab distance; grows with very wide borders.
pub const CORNER_GRAB: i32 = 18;

/// Classic menu width, item height and outer border thickness.
pub const MENU_WIDTH: i32 = 124;
pub const MENU_ITEM_HEIGHT: i32 = 22;
pub const MENU_BORDER: i32 = 2;

/// `min(configured, floor(width/2), floor(height/2))` for a rectangle.
pub fn effective_radius(rect: Rectangle, requested: u32) -> i32 {
    let w = rect.dx().max(0);
    let h = rect.dy().max(0);
    let max = w.min(h) / 2;
    requested.min(i32::MAX as u32).min(max as u32) as i32
}

/// True when the centre of pixel `(x, y)` lies inside `rect` with corner
/// radius `radius`.  This is the single shape rule shared by painting,
/// hit testing and occlusion.
pub fn rounded_contains_pixel(rect: Rectangle, radius: i32, x: i32, y: i32) -> bool {
    if rect.is_empty() || x < rect.min.x || x >= rect.max.x || y < rect.min.y || y >= rect.max.y {
        return false;
    }
    let r = radius.max(0).min(rect.dx() / 2).min(rect.dy() / 2);
    if r == 0 {
        return true;
    }
    let left = 2i64 * (rect.min.x as i64 + r as i64);
    let right = 2i64 * (rect.max.x as i64 - r as i64);
    let top = 2i64 * (rect.min.y as i64 + r as i64);
    let bottom = 2i64 * (rect.max.y as i64 - r as i64);
    let px = 2i64 * x as i64 + 1;
    let py = 2i64 * y as i64 + 1;
    let dx = if px < left { left - px } else if px > right { px - right } else { 0 };
    let dy = if py < top { top - py } else if py > bottom { py - bottom } else { 0 };
    let rr = 4i64 * r as i64 * r as i64;
    dx * dx + dy * dy <= rr
}

/// Integer pixel point as the pointer reports it: the pixel it falls in.
pub fn rounded_contains(rect: Rectangle, radius: i32, pt: Point) -> bool {
    rounded_contains_pixel(rect, radius, pt.x, pt.y)
}

fn isqrt(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut s = (n as f64).sqrt() as i64;
    while (s + 1) * (s + 1) <= n {
        s += 1;
    }
    while s * s > n {
        s -= 1;
    }
    s
}

fn div_ceil(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b > 0 { q + 1 } else { q }
}

/// The inclusive pixel-centre x range `[start, end)` painted in row `y` of
/// a rounded rectangle; `None` when the row has no inside pixels.
pub fn rounded_row_span(rect: Rectangle, radius: i32, y: i32) -> Option<(i32, i32)> {
    if rect.is_empty() || y < rect.min.y || y >= rect.max.y {
        return None;
    }
    let r = radius.max(0).min(rect.dx() / 2).min(rect.dy() / 2);
    if r == 0 {
        return Some((rect.min.x, rect.max.x));
    }
    let py = 2i64 * y as i64 + 1;
    let top = 2i64 * (rect.min.y as i64 + r as i64);
    let bottom = 2i64 * (rect.max.y as i64 - r as i64);
    let cy = if py < top {
        top
    } else if py > bottom {
        bottom
    } else {
        return Some((rect.min.x, rect.max.x));
    };
    let dy = (cy - py).abs();
    let rr = 4i64 * r as i64 * r as i64;
    let d = rr - dy * dy;
    if d < 0 {
        return None;
    }
    let max_dx = isqrt(d);
    let left_center = 2i64 * (rect.min.x as i64 + r as i64);
    let right_center = 2i64 * (rect.max.x as i64 - r as i64);
    let left = div_ceil(left_center - max_dx - 1, 2) as i32;
    let right = ((right_center + max_dx - 1) / 2 + 1) as i32;
    let x0 = rect.min.x.max(left);
    let x1 = rect.max.x.min(right);
    (x0 < x1).then_some((x0, x1))
}

/// Which bevel colour a pixel of the outer bevel ring takes: highlight on
/// the top/left half (including rounded arcs), shadow on bottom/right.
pub fn bevel_is_highlight(rect: Rectangle, radius: i32, x: i32, y: i32) -> bool {
    let fx = x as f64 + 0.5;
    let fy = y as f64 + 0.5;
    let (x0, y0) = (rect.min.x as f64, rect.min.y as f64);
    let (x1, y1) = (rect.max.x as f64, rect.max.y as f64);
    let r = radius.max(0).min(rect.dx() / 2).min(rect.dy() / 2) as f64;
    if r > 0.0 {
        let left = fx < x0 + r;
        let right = fx > x1 - r;
        let top = fy < y0 + r;
        let bottom = fy > y1 - r;
        if (left || right) && (top || bottom) {
            if left && top {
                return true;
            }
            if right && bottom {
                return false;
            }
            if right && top {
                let dx = fx - (x1 - r);
                let dy = (y0 + r) - fy;
                return dy >= dx;
            }
            let dx = (x0 + r) - fx;
            let dy = fy - (y1 - r);
            return dx >= dy;
        }
    }
    let dt = fy - y0;
    let db = y1 - fy;
    let dl = fx - x0;
    let dr = x1 - fx;
    let m = dt.min(db).min(dl).min(dr);
    dt == m || dl == m
}

/// True when every corner pixel of `rect` lies inside the rounded `shape`
/// (convex, so the whole rectangle is inside).  Used by renderers whose
/// primitives only clip to rectangles.
pub fn rect_inside_rounded(shape: Rectangle, radius: i32, rect: Rectangle) -> bool {
    if rect.is_empty() {
        return true;
    }
    let corners = [
        (rect.min.x, rect.min.y),
        (rect.max.x - 1, rect.min.y),
        (rect.min.x, rect.max.y - 1),
        (rect.max.x - 1, rect.max.y - 1),
    ];
    corners
        .into_iter()
        .all(|(x, y)| rounded_contains_pixel(shape, radius, x, y))
}

/// Rectangles covering a rounded shape exactly, grouping rows with the same span.
pub fn rounded_cover_rects(rect: Rectangle, radius: i32) -> Vec<Rectangle> {
    if rect.is_empty() {
        return Vec::new();
    }
    if radius <= 0 {
        return vec![rect];
    }
    let mut out = Vec::new();
    let mut run: Option<(i32, i32, i32)> = None;
    for y in rect.min.y..rect.max.y {
        let span = rounded_row_span(rect, radius, y);
        if let Some((x0, x1, _)) = run
            && span == Some((x0, x1))
        {
            continue;
        }
        if let Some((x0, x1, y0)) = run.take() {
            out.push(Rectangle::from_coords(x0, y0, x1, y));
        }
        run = span.map(|(x0, x1)| (x0, x1, y));
    }
    if let Some((x0, x1, y0)) = run {
        out.push(Rectangle::from_coords(x0, y0, x1, rect.max.y));
    }
    out
}

/// One resolved menu layout: outer rectangle, item paint/hit rectangles and
/// text placement all derive from the same fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuLayout {
    pub origin: Point,
    pub count: usize,
    pub item_gap: i32,
    pub item_inset: i32,
    pub outer_radius: u32,
    pub item_radius: u32,
}

impl MenuLayout {
    pub fn new(
        origin: Point,
        count: usize,
        item_gap: u32,
        item_inset: u32,
        outer_radius: u32,
        item_radius: u32,
    ) -> Self {
        Self {
            origin,
            count,
            item_gap: item_gap as i32,
            item_inset: item_inset as i32,
            outer_radius,
            item_radius,
        }
    }

    pub fn height(&self) -> i32 {
        let n = self.count as i32;
        let gaps = if n > 1 { (n - 1) * self.item_gap } else { 0 };
        (n * MENU_ITEM_HEIGHT + gaps + 2 * MENU_BORDER)
            .max(MENU_ITEM_HEIGHT + 2 * MENU_BORDER)
    }

    pub fn outer(&self) -> Rectangle {
        Rectangle::from_coords(
            self.origin.x,
            self.origin.y,
            self.origin.x + MENU_WIDTH,
            self.origin.y + self.height(),
        )
    }

    pub fn outer_radius(&self) -> i32 {
        effective_radius(self.outer(), self.outer_radius)
    }

    pub fn item_rect(&self, index: usize) -> Rectangle {
        let x0 = self.origin.x + MENU_BORDER + self.item_inset;
        let x1 = (self.origin.x + MENU_WIDTH - MENU_BORDER - self.item_inset).max(x0);
        let y0 = self.origin.y + MENU_BORDER + index as i32 * (MENU_ITEM_HEIGHT + self.item_gap);
        Rectangle::from_coords(x0, y0, x1, y0 + MENU_ITEM_HEIGHT)
    }

    pub fn item_radius(&self, index: usize) -> i32 {
        effective_radius(self.item_rect(index), self.item_radius)
    }

    /// Text origin and maximum character count for an item.
    pub fn text(&self, index: usize, step_width: i32) -> (Point, usize) {
        let item = self.item_rect(index);
        let step = step_width.max(1);
        let max_chars = ((item.dx() - 12) / step).max(1) as usize;
        (Point::new(item.min.x + 6, item.min.y + 7), max_chars)
    }

    /// The item under `pt`, respecting gaps, insets and rounded corners.
    pub fn hit(&self, pt: Point) -> Option<usize> {
        if !rounded_contains(self.outer(), self.outer_radius(), pt) {
            return None;
        }
        (0..self.count).find(|&i| {
            let r = self.item_rect(i);
            rounded_contains(r, effective_radius(r, self.item_radius), pt)
        })
    }
}

/// What a point over a window hits.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WindowHit {
    Outside,
    Corner(ResizeCorner),
    Edge,
    Titlebar,
    Scrollbar,
    Content,
}

impl WindowHit {
    /// Today's `BorderHit::Inside`: not a move/resize grab.
    pub fn is_interior(self) -> bool {
        matches!(self, Self::Titlebar | Self::Scrollbar | Self::Content)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct WindowGeometry {
    outer: Rectangle,
    border: i32,
    titlebar: bool,
    corner_radius: u32,
}

impl WindowGeometry {
    /// `outer` is canonicalised; every derived rect stays inside it.
    pub fn new(outer: Rectangle, border_width: u32, titlebar: bool) -> Self {
        let border = i32::try_from(border_width).unwrap_or(i32::MAX);
        Self { outer: outer.canonical(), border, titlebar, corner_radius: 0 }
    }

    /// The same geometry with a configured outer corner radius.
    pub fn with_radius(mut self, corner_radius: u32) -> Self {
        self.corner_radius = corner_radius;
        self
    }

    pub fn corner_radius(&self) -> u32 {
        self.corner_radius
    }

    /// Configured radius clamped to the outer rectangle.
    pub fn outer_radius(&self) -> i32 {
        effective_radius(self.outer, self.corner_radius)
    }

    /// `max(effectiveOuterRadius - borderWidth, 0)`.
    pub fn inner_radius(&self) -> i32 {
        (self.outer_radius() - self.border).max(0)
    }

    /// True when `pt` is inside the rounded outer shape (not a transparent corner).
    pub fn outer_contains(&self, pt: Point) -> bool {
        rounded_contains(self.outer, self.outer_radius(), pt)
    }

    pub fn outer(&self) -> Rectangle {
        self.outer
    }

    pub fn border_width(&self) -> i32 {
        self.border
    }

    /// False at width 0: skip painting the border.
    pub fn has_border(&self) -> bool {
        self.border > 0 && !self.outer.is_empty()
    }

    /// The rect the border surrounds (titlebar and content), `WindowLayers::inner`.
    pub fn inner(&self) -> Rectangle {
        let o = self.outer;
        let bx = self.border.min(o.dx() - o.dx() / 2);
        let by = self.border.min(o.dy() - o.dy() / 2);
        let (x0, y0) = (o.min.x + bx, o.min.y + by);
        Rectangle::from_coords(x0, y0, (o.max.x - bx).max(x0), (o.max.y - by).max(y0))
    }

    /// Top, bottom, left, right; each empty at width 0.
    pub fn border_strips(&self) -> [Rectangle; 4] {
        let (o, i) = (self.outer, self.inner());
        [
            Rectangle::from_coords(o.min.x, o.min.y, o.max.x, i.min.y),
            Rectangle::from_coords(o.min.x, i.max.y, o.max.x, o.max.y),
            Rectangle::from_coords(o.min.x, i.min.y, i.min.x, i.max.y),
            Rectangle::from_coords(i.max.x, i.min.y, o.max.x, i.max.y),
        ]
    }

    pub fn titlebar(&self) -> Option<Rectangle> {
        if !self.titlebar {
            return None;
        }
        let i = self.inner();
        let y1 = i.min.y.saturating_add(TITLEBAR_PX).min(i.max.y);
        Some(Rectangle::from_coords(i.min.x, i.min.y, i.max.x, y1))
    }

    /// The window body: inner minus any titlebar.
    pub fn content(&self) -> Rectangle {
        let i = self.inner();
        let y0 = self.titlebar().map_or(i.min.y, |t| t.max.y);
        Rectangle::from_coords(i.min.x, y0, i.max.x, i.max.y)
    }

    /// The rect allocated and published as the window's named image.
    pub fn publish(&self) -> Option<Rectangle> {
        Some(self.content()).filter(|r| !r.is_empty())
    }

    pub fn scroll(&self) -> Rectangle {
        let c = self.content();
        Rectangle::from_coords(c.min.x, c.min.y, (c.min.x + SCROLL_W).min(c.max.x), c.max.y)
    }

    /// The 1px rule right of the scroll strip, when it fits.
    pub fn scroll_rule(&self) -> Option<Rectangle> {
        let (c, s) = (self.content(), self.scroll());
        (s.max.x < c.max.x && !c.is_empty())
            .then(|| Rectangle::from_coords(s.max.x, c.min.y, s.max.x + 1, c.max.y))
    }

    /// Text bounds fed to `ConsoleLayout::new`.
    pub fn text(&self) -> Rectangle {
        let c = self.content();
        let x0 = (c.min.x + SCROLL_W + 1).min(c.max.x);
        Rectangle::from_coords(x0, c.min.y, c.max.x, c.max.y)
    }

    /// Border width + 3, so a borderless window can still be grabbed.
    pub fn grab_width(&self) -> i32 {
        self.border.saturating_add(GRAB_EXTRA)
    }

    pub fn corner_grab(&self) -> i32 {
        CORNER_GRAB.max(self.grab_width())
    }

    pub fn hit(&self, pt: Point) -> WindowHit {
        let r = self.outer;
        if !r.contains(pt) || !self.outer_contains(pt) {
            return WindowHit::Outside;
        }
        let (left, right) = (pt.x - r.min.x, r.max.x - pt.x);
        let (top, bottom) = (pt.y - r.min.y, r.max.y - pt.y);
        let g = self.grab_width();
        let c = self.corner_grab();
        let arc = self.arc_corner(pt, g);
        if arc.is_some() || left < g || right <= g || top < g || bottom <= g {
            if let Some(corner) = arc {
                return WindowHit::Corner(corner);
            }
            let (cl, cr, ct, cb) = (left < c, right <= c, top < c, bottom <= c);
            return match () {
                _ if cl && ct => WindowHit::Corner(ResizeCorner::NW),
                _ if cr && ct => WindowHit::Corner(ResizeCorner::NE),
                _ if cl && cb => WindowHit::Corner(ResizeCorner::SW),
                _ if cr && cb => WindowHit::Corner(ResizeCorner::SE),
                _ => WindowHit::Edge,
            };
        }
        if self.titlebar().is_some_and(|t| t.contains(pt)) {
            WindowHit::Titlebar
        } else if self.scroll().contains(pt) {
            WindowHit::Scrollbar
        } else {
            WindowHit::Content
        }
    }

    /// A point inside a rounded corner's grab band (radially within
    /// `grab_width` of the outer arc).
    fn arc_corner(&self, pt: Point, grab: i32) -> Option<ResizeCorner> {
        let radius = self.outer_radius();
        if radius <= 0 {
            return None;
        }
        let fx = pt.x as f64 + 0.5;
        let fy = pt.y as f64 + 0.5;
        let r = radius as f64;
        let g = grab as f64;
        let (x0, y0) = (self.outer.min.x as f64, self.outer.min.y as f64);
        let (x1, y1) = (self.outer.max.x as f64, self.outer.max.y as f64);
        let check = |cx: f64, cy: f64, inside_x: bool, inside_y: bool, corner| {
            if !(inside_x && inside_y) {
                return None;
            }
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            (d <= r && d >= (r - g).max(0.0)).then_some(corner)
        };
        check(x0 + r, y0 + r, fx < x0 + r, fy < y0 + r, ResizeCorner::NW)
            .or_else(|| {
                check(x1 - r, y0 + r, fx > x1 - r, fy < y0 + r, ResizeCorner::NE)
            })
            .or_else(|| {
                check(x1 - r, y1 - r, fx > x1 - r, fy > y1 - r, ResizeCorner::SE)
            })
            .or_else(|| {
                check(x0 + r, y1 - r, fx < x0 + r, fy > y1 - r, ResizeCorner::SW)
            })
    }

    /// Smallest outer size: the classic minimum, grown so text stays visible.
    pub fn min_size(&self) -> (i32, i32) {
        let b2 = self.border.saturating_mul(2);
        let title = if self.titlebar { TITLEBAR_PX } else { 0 };
        (
            MIN_WIN_W.max(b2.saturating_add(SCROLL_W + 2)),
            MIN_WIN_H.max(b2.saturating_add(title + 1)),
        )
    }

    /// Drag `corner` by `(dx, dy)`, anchoring the opposite corner.
    pub fn resize(&self, corner: ResizeCorner, dx: i32, dy: i32) -> Rectangle {
        let o = self.outer;
        let (mw, mh) = self.min_size();
        let grow_x = || o.max.x.saturating_add(dx).max(o.min.x.saturating_add(mw));
        let grow_y = || o.max.y.saturating_add(dy).max(o.min.y.saturating_add(mh));
        let pull_x = || o.min.x.saturating_add(dx).min(o.max.x.saturating_sub(mw));
        let pull_y = || o.min.y.saturating_add(dy).min(o.max.y.saturating_sub(mh));
        match corner {
            ResizeCorner::SE => Rectangle::from_coords(o.min.x, o.min.y, grow_x(), grow_y()),
            ResizeCorner::NE => Rectangle::from_coords(o.min.x, pull_y(), grow_x(), o.max.y),
            ResizeCorner::SW => Rectangle::from_coords(pull_x(), o.min.y, o.max.x, grow_y()),
            ResizeCorner::NW => Rectangle::from_coords(pull_x(), pull_y(), o.max.x, o.max.y),
        }
    }
}
