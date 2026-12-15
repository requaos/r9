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
}

impl WindowGeometry {
    /// `outer` is canonicalised; every derived rect stays inside it.
    pub fn new(outer: Rectangle, border_width: u32, titlebar: bool) -> Self {
        let border = i32::try_from(border_width).unwrap_or(i32::MAX);
        Self { outer: outer.canonical(), border, titlebar }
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
        if !r.contains(pt) {
            return WindowHit::Outside;
        }
        let (left, right) = (pt.x - r.min.x, r.max.x - pt.x);
        let (top, bottom) = (pt.y - r.min.y, r.max.y - pt.y);
        let g = self.grab_width();
        if left < g || right <= g || top < g || bottom <= g {
            let c = self.corner_grab();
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
