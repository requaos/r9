//! Software compositing effects for the native rio desktop: straight-alpha
//! source-over, isolated body opacity layers, cached drop shadows, damage
//! extents and a back-to-front display list (design §6 "Composition").
//!
//! Frames are [`guitools::pixel::Image`] rasters whose pixel `(0, 0)` is the
//! screen origin.  Blending reuses [`guitools::pixel::Rgba::over`].

use guitools::canvas::Draw;
use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{Rgba, ShadowSpec};
use r9_draw::geom::{Point, Rectangle};

use crate::geometry::{bevel_is_highlight, effective_radius, rounded_contains_pixel, rounded_row_span};
use crate::ornament::OrnamentQuad;

/// Contract colour as a raster pixel.
pub const fn px(c: Rgba) -> Px {
    Px::rgba(c.r, c.g, c.b, c.a)
}

/// Body alpha scaled once by an opacity percent: `(a × p + 50) / 100`.
pub const fn scale_alpha(a: u8, percent: u8) -> u8 {
    let p = if percent > 100 { 100 } else { percent };
    ((a as u32 * p as u32 + 50) / 100) as u8
}

/// Work done by the compositor, for the performance gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Times the body scratch buffer had to grow.
    pub scratch_allocs: u64,
    /// Pixels written by a real source-over (not a replacement or skip).
    pub blends: u64,
    /// Shadow coverage masks blurred (cache misses and streamed masks).
    pub shadow_builds: u64,
    pub shadow_hits: u64,
    /// Bodies painted straight into the frame at 100 % opacity.
    pub direct_bodies: u64,
    /// Bodies rendered through the isolated scratch layer.
    pub layered_bodies: u64,
}

const EMPTY: Rectangle = Rectangle::from_coords(0, 0, 0, 0);

fn image_bounds(img: &Image, origin: Point) -> Rectangle {
    Rectangle::from_coords(
        origin.x,
        origin.y,
        origin.x.saturating_add(img.width.min(i32::MAX as u32) as i32),
        origin.y.saturating_add(img.height.min(i32::MAX as u32) as i32),
    )
}

/// Canonical rounded straight-alpha source-over for ornament quads.
///
/// Opaque destinations use `out = (src * src_a + dst * (255 - src_a) + 127) / 255`
/// with output alpha 255. Transparent destinations take the source unchanged
/// (straight alpha preserved). For partial destination alpha:
/// `out_a = (sa * 255 + da * (255 - sa) + 127) / 255` and
/// `out_c = (s * sa * 255 + d * da * (255 - sa) + 127 * out_a) / (255 * out_a)`,
/// which reduces exactly to the opaque rule at `da = 255` and to the source at
/// `da = 0`.
#[inline]
fn blend_ornament_px(dst: Px, src: Px) -> Px {
    if src.a == 0 {
        return dst;
    }
    if src.a == 255 || dst.a == 0 {
        return src;
    }
    let sa = src.a as u32;
    let da = dst.a as u32;
    if da == 255 {
        let mix = |s: u8, d: u8| ((s as u32 * sa + d as u32 * (255 - sa) + 127) / 255) as u8;
        return Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), 255);
    }
    let out_a = (sa * 255 + da * (255 - sa) + 127) / 255;
    let mix = |s: u8, d: u8| {
        ((s as u32 * sa * 255 + d as u32 * da * (255 - sa) + 127 * out_a) / (255 * out_a)) as u8
    };
    Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), out_a as u8)
}

/// 5×7 glyph rows taken once per rune from `guitools::canvas`.
struct Glyphs {
    cell: Image,
}

impl Glyphs {
    fn new() -> Self {
        Self { cell: Image::filled(5, 7, Px::TRANSPARENT) }
    }

    fn bits(&mut self, ch: char) -> [u8; 7] {
        let mut rows = [0u8; 7];
        if ch == ' ' {
            return rows;
        }
        self.cell.clear(Px::TRANSPARENT);
        self.cell.char(0, 0, ch, 1, Px::WHITE);
        for (y, row) in rows.iter_mut().enumerate() {
            for x in 0..5 {
                if self.cell.pixel(x, y as u32).a != 0 {
                    *row |= 1 << (4 - x);
                }
            }
        }
        rows
    }
}

/// A clipped drawing surface in screen coordinates.  Opaque colours
/// replace, translucent ones source-over, fully transparent ones are skipped.
pub struct Canvas<'a> {
    img: &'a mut Image,
    origin: Point,
    clip: Rectangle,
    shape_clip: Option<(Rectangle, i32)>,
    counters: &'a mut Counters,
    glyphs: &'a mut Glyphs,
}

impl<'a> Canvas<'a> {
    fn new(
        img: &'a mut Image,
        origin: Point,
        clip: Rectangle,
        counters: &'a mut Counters,
        glyphs: &'a mut Glyphs,
    ) -> Self {
        let clip = clip.intersect(image_bounds(img, origin)).unwrap_or(EMPTY);
        Self { img, origin, clip, shape_clip: None, counters, glyphs }
    }

    pub fn clip(&self) -> Rectangle {
        self.clip
    }

    /// Restrict every subsequent pixel operation to a rounded shape.
    pub fn set_clip_shape(&mut self, rect: Rectangle, radius: i32) {
        self.shape_clip = (radius > 0).then_some((rect, radius));
    }

    #[inline]
    fn in_shape(&self, x: i32, y: i32) -> bool {
        match self.shape_clip {
            Some((rect, radius)) => rounded_contains_pixel(rect, radius, x, y),
            None => true,
        }
    }

    fn shape_span(&self, y: i32) -> Option<(i32, i32)> {
        match self.shape_clip {
            Some((rect, radius)) => rounded_row_span(rect, radius, y),
            None => None,
        }
    }

    #[inline]
    fn index(&self, x: i32, y: i32) -> usize {
        (y - self.origin.y) as usize * self.img.width as usize + (x - self.origin.x) as usize
    }

    #[inline]
    fn put_px(&mut self, i: usize, c: Px) {
        match c.a {
            0 => {}
            255 => self.img.pixels[i] = c,
            _ => {
                self.img.pixels[i] = self.img.pixels[i].over(c);
                self.counters.blends += 1;
            }
        }
    }

    /// One pixel, clipped.
    pub fn put(&mut self, x: i32, y: i32, c: Px) {
        if self.clip.contains(Point::new(x, y)) && self.in_shape(x, y) {
            let i = self.index(x, y);
            self.put_px(i, c);
        }
    }

    fn fill_span(&mut self, y: i32, x0: i32, x1: i32, c: Px) {
        if c.a == 0 || x0 >= x1 {
            return;
        }
        let x0 = x0.max(self.clip.min.x);
        let x1 = x1.min(self.clip.max.x);
        if x0 >= x1 {
            return;
        }
        let i0 = self.index(x0, y);
        let row = &mut self.img.pixels[i0..i0 + (x1 - x0) as usize];
        if c.a == 255 {
            row.fill(c);
        } else {
            for p in row.iter_mut() {
                *p = p.over(c);
            }
            self.counters.blends += (x1 - x0) as u64;
        }
    }

    pub fn fill(&mut self, r: Rectangle, c: Px) {
        if c.a == 0 {
            return;
        }
        let Some(r) = r.intersect(self.clip) else { return };
        for y in r.min.y..r.max.y {
            let (mut x0, mut x1) = (r.min.x, r.max.x);
            if let Some((sx0, sx1)) = self.shape_span(y) {
                x0 = x0.max(sx0);
                x1 = x1.min(sx1);
            }
            self.fill_span(y, x0, x1, c);
        }
    }

    /// Ordered ornament quads clipped to this canvas, composited with the
    /// canonical rounded straight-alpha ornament rule.
    pub fn paint_ornament_quads(&mut self, quads: &[OrnamentQuad]) {
        for q in quads {
            if q.color.a == 0 {
                continue;
            }
            let Some(r) = q.rect.intersect(self.clip) else { continue };
            let c = px(q.color);
            for y in r.min.y..r.max.y {
                let (mut x0, mut x1) = (r.min.x, r.max.x);
                if let Some((shape, _)) = self.shape_clip {
                    if !(shape.min.y..shape.max.y).contains(&y) {
                        continue;
                    }
                    match self.shape_span(y) {
                        Some((sx0, sx1)) => {
                            x0 = x0.max(sx0);
                            x1 = x1.min(sx1);
                        }
                        None => continue,
                    }
                }
                if x0 >= x1 {
                    continue;
                }
                let i0 = self.index(x0, y);
                let row = &mut self.img.pixels[i0..i0 + (x1 - x0) as usize];
                if c.a == 255 {
                    row.fill(c);
                } else {
                    for p in row.iter_mut() {
                        *p = blend_ornament_px(*p, c);
                    }
                    self.counters.blends += (x1 - x0) as u64;
                }
            }
        }
    }

    /// A rounded rectangle fill; radius 0 is the exact classic fill.
    pub fn fill_rounded(&mut self, rect: Rectangle, radius: i32, c: Px) {
        if radius <= 0 {
            self.fill(rect, c);
            return;
        }
        if c.a == 0 || rect.is_empty() {
            return;
        }
        let Some(area) = rect.intersect(self.clip) else { return };
        let radius = effective_radius(rect, radius as u32);
        for y in area.min.y..area.max.y {
            let Some((sx0, sx1)) = rounded_row_span(rect, radius, y) else { continue };
            let mut x0 = area.min.x.max(sx0);
            let mut x1 = area.max.x.min(sx1);
            if let Some((cx0, cx1)) = self.shape_span(y) {
                x0 = x0.max(cx0);
                x1 = x1.min(cx1);
            }
            self.fill_span(y, x0, x1, c);
        }
    }

    /// The rounded ring `outer` minus `inner`; radius 0 matches [`Canvas::border`].
    pub fn border_rounded(
        &mut self,
        outer: Rectangle,
        outer_radius: i32,
        inner: Rectangle,
        inner_radius: i32,
        c: Px,
    ) {
        if outer_radius <= 0 && inner_radius <= 0 {
            self.border(outer, inner, c);
            return;
        }
        if c.a == 0 || outer.is_empty() {
            return;
        }
        let Some(area) = outer.intersect(self.clip) else { return };
        let inner = inner.intersect(outer);
        for y in area.min.y..area.max.y {
            let Some((ox0, ox1)) = rounded_row_span(outer, outer_radius, y) else { continue };
            let (mut x0, mut x1) = (area.min.x.max(ox0), area.max.x.min(ox1));
            if let Some((sx0, sx1)) = self.shape_span(y) {
                x0 = x0.max(sx0);
                x1 = x1.min(sx1);
            }
            if x0 >= x1 {
                continue;
            }
            let hole = inner.and_then(|ir| rounded_row_span(ir, inner_radius, y));
            match hole {
                Some((hx0, hx1)) if hx0 < x1 && hx1 > x0 => {
                    self.fill_span(y, x0, hx0.min(x1), c);
                    self.fill_span(y, hx1.max(x0), x1, c);
                }
                _ => self.fill_span(y, x0, x1, c),
            }
        }
    }

    /// A window border with an optional bevel: the outer bevel ring takes
    /// highlight/shadow and the rest of the band takes `base`.
    #[allow(clippy::too_many_arguments)]
    pub fn border_beveled(
        &mut self,
        outer: Rectangle,
        outer_radius: i32,
        inner: Rectangle,
        inner_radius: i32,
        thickness: i32,
        base: Px,
        highlight: Px,
        shadow: Px,
    ) {
        if thickness <= 0 {
            self.border_rounded(outer, outer_radius, inner, inner_radius, base);
            return;
        }
        if outer.is_empty() {
            return;
        }
        let Some(area) = outer.intersect(self.clip) else { return };
        let inner = inner.intersect(outer);
        let inset = outer.inset(thickness);
        let inset_radius = (outer_radius - thickness).max(0);
        for y in area.min.y..area.max.y {
            let Some((ox0, ox1)) = rounded_row_span(outer, outer_radius, y) else { continue };
            let (mut x0, mut x1) = (area.min.x.max(ox0), area.max.x.min(ox1));
            if let Some((sx0, sx1)) = self.shape_span(y) {
                x0 = x0.max(sx0);
                x1 = x1.min(sx1);
            }
            if x0 >= x1 {
                continue;
            }
            let hole = inner.and_then(|ir| rounded_row_span(ir, inner_radius, y));
            for x in x0..x1 {
                if hole.is_some_and(|(a, b)| x >= a && x < b) {
                    continue;
                }
                let in_ring = inset.is_empty()
                    || !rounded_contains_pixel(inset, inset_radius, x, y);
                let c = if in_ring {
                    if bevel_is_highlight(outer, outer_radius, x, y) { highlight } else { shadow }
                } else {
                    base
                };
                if self.clip.contains(Point::new(x, y)) && self.in_shape(x, y) {
                    let i = self.index(x, y);
                    self.put_px(i, c);
                }
            }
        }
    }

    /// A raised rounded item face: `face` with a `thickness` bevel ring.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_beveled_rounded(
        &mut self,
        rect: Rectangle,
        radius: i32,
        thickness: i32,
        face: Px,
        highlight: Px,
        shadow: Px,
    ) {
        self.fill_rounded(rect, radius, face);
        if thickness <= 0 || rect.is_empty() {
            return;
        }
        let Some(area) = rect.intersect(self.clip) else { return };
        let radius = effective_radius(rect, radius.max(0) as u32);
        let inset = rect.inset(thickness);
        let inset_radius = (radius - thickness).max(0);
        for y in area.min.y..area.max.y {
            let Some((ox0, ox1)) = rounded_row_span(rect, radius, y) else { continue };
            let (mut x0, mut x1) = (area.min.x.max(ox0), area.max.x.min(ox1));
            if let Some((sx0, sx1)) = self.shape_span(y) {
                x0 = x0.max(sx0);
                x1 = x1.min(sx1);
            }
            for x in x0..x1 {
                if !inset.is_empty() && rounded_contains_pixel(inset, inset_radius, x, y) {
                    continue;
                }
                let c = if bevel_is_highlight(rect, radius, x, y) { highlight } else { shadow };
                if self.clip.contains(Point::new(x, y)) && self.in_shape(x, y) {
                    let i = self.index(x, y);
                    self.put_px(i, c);
                }
            }
        }
    }

    /// A `t`-pixel outline as four non-overlapping strips.
    pub fn frame(&mut self, r: Rectangle, t: i32, c: Px) {
        let t = t.max(1);
        if r.is_empty() {
            return;
        }
        if t.saturating_mul(2) >= r.dx() || t.saturating_mul(2) >= r.dy() {
            self.fill(r, c);
            return;
        }
        self.border(r, r.inset(t), c);
    }

    /// The strips of `outer` not covered by `inner`; nothing is painted under `inner`.
    pub fn border(&mut self, outer: Rectangle, inner: Rectangle, c: Px) {
        let Some(inner) = inner.intersect(outer) else {
            self.fill(outer, c);
            return;
        };
        let (o, i) = (outer, inner);
        self.fill(Rectangle::from_coords(o.min.x, o.min.y, o.max.x, i.min.y), c);
        self.fill(Rectangle::from_coords(o.min.x, i.max.y, o.max.x, o.max.y), c);
        self.fill(Rectangle::from_coords(o.min.x, i.min.y, i.min.x, i.max.y), c);
        self.fill(Rectangle::from_coords(i.max.x, i.min.y, o.max.x, i.max.y), c);
    }

    /// Source-over a straight-alpha tile with its top-left at `at`.
    pub fn blit(&mut self, src: &Image, at: Point) {
        self.blit_scaled(src, at, 100);
    }

    fn blit_scaled(&mut self, src: &Image, at: Point, percent: u8) {
        let Some(r) = image_bounds(src, at).intersect(self.clip) else { return };
        let sw = src.width as usize;
        for y in r.min.y..r.max.y {
            let (mut x0, mut x1) = (r.min.x, r.max.x);
            if let Some((sx0, sx1)) = self.shape_span(y) {
                x0 = x0.max(sx0);
                x1 = x1.min(sx1);
            }
            if x0 >= x1 {
                continue;
            }
            let s0 = (y - at.y) as usize * sw + (x0 - at.x) as usize;
            let d0 = self.index(x0, y);
            for k in 0..(x1 - x0) as usize {
                let mut c = src.pixels[s0 + k];
                if percent < 100 {
                    c.a = scale_alpha(c.a, percent);
                }
                self.put_px(d0 + k, c);
            }
        }
    }

    /// Builtin 5×7 text with a `6 × scale` advance, clipped per pixel.
    pub fn text(&mut self, x: i32, y: i32, s: &str, scale: i32, c: Px) {
        let sc = scale.max(1);
        for (n, ch) in s.chars().enumerate() {
            let cx = x.saturating_add((n as i32).saturating_mul(6 * sc));
            let cell = Rectangle::from_coords(cx, y, cx.saturating_add(5 * sc), y.saturating_add(7 * sc));
            if cell.intersect(self.clip).is_none() {
                continue;
            }
            for (row, bits) in self.glyphs.bits(ch).into_iter().enumerate() {
                for col in 0..5 {
                    if bits & (1 << (4 - col)) != 0 {
                        let px0 = cx + col * sc;
                        let py0 = y + row as i32 * sc;
                        self.fill(Rectangle::from_coords(px0, py0, px0 + sc, py0 + sc), c);
                    }
                }
            }
        }
    }
}

/// Window footprint plus shadow geometry, ready to paint or invalidate.
struct ShadowGeom {
    key: (u32, u32, u32, u32, u32),
    mw: usize,
    mh: usize,
    origin: Point,
    grow: i32,
    corner: u32,
}

fn shadow_geom(window: Rectangle, s: &ShadowSpec, corner_radius: u32) -> Option<ShadowGeom> {
    if s.color.a == 0 || window.is_empty() {
        return None;
    }
    let (w, h) = (window.dx() as i64, window.dy() as i64);
    let grow = s.spread as i64 + s.radius as i64;
    let mw = w + 2 * grow;
    let mh = h + 2 * grow;
    let ox = window.min.x as i64 - grow + s.offset_x as i64;
    let oy = window.min.y as i64 - grow + s.offset_y as i64;
    let fits = |v: i64| (i32::MIN as i64..=i32::MAX as i64).contains(&v);
    if !(fits(ox) && fits(oy) && fits(ox + mw) && fits(oy + mh)) {
        return None;
    }
    let corner = effective_radius(window, corner_radius) as u32;
    Some(ShadowGeom {
        key: (w as u32, h as u32, s.spread, s.radius, corner),
        mw: mw as usize,
        mh: mh as usize,
        origin: Point::new(ox as i32, oy as i32),
        grow: grow as i32,
        corner,
    })
}

/// Screen extent a shadow can touch, or `None` when it paints nothing.
pub fn shadow_extent(window: Rectangle, s: &ShadowSpec) -> Option<Rectangle> {
    shadow_extent_rounded(window, s, 0)
}

pub fn shadow_extent_rounded(
    window: Rectangle,
    s: &ShadowSpec,
    corner_radius: u32,
) -> Option<Rectangle> {
    let g = shadow_geom(window, s, corner_radius)?;
    Some(Rectangle::from_coords(
        g.origin.x,
        g.origin.y,
        g.origin.x + g.mw as i32,
        g.origin.y + g.mh as i32,
    ))
}

/// A window's footprint unioned with its shadow extent.
pub fn window_extent(window: Rectangle, shadow: Option<&ShadowSpec>) -> Rectangle {
    window_extent_rounded(window, shadow, 0)
}

pub fn window_extent_rounded(
    window: Rectangle,
    shadow: Option<&ShadowSpec>,
    corner_radius: u32,
) -> Rectangle {
    match shadow.and_then(|s| shadow_extent_rounded(window, s, corner_radius)) {
        Some(e) => window.union(e),
        None => window,
    }
}

/// Damage for a move, resize, hide, raise or style change: the union of the
/// old and new window+shadow extents, clipped to `screen`.
pub fn damage(
    screen: Rectangle,
    old: Option<(Rectangle, Option<&ShadowSpec>)>,
    new: Option<(Rectangle, Option<&ShadowSpec>)>,
) -> Option<Rectangle> {
    let ext = |v: Option<(Rectangle, Option<&ShadowSpec>)>| {
        v.and_then(|(w, s)| window_extent(w, s).intersect(screen))
    };
    match (ext(old), ext(new)) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// Running-sum box filter of radius `r`, zero outside `src`.
fn box_pass(src: &[u8], dst: &mut [u8], r: usize) {
    let n = src.len();
    let d = 2 * r as u64 + 1;
    let mut sum: u64 = src[..n.min(r + 1)].iter().map(|&v| v as u64).sum();
    for i in 0..n {
        dst[i] = ((sum + d / 2) / d) as u8;
        if let Some(&v) = src.get(i + r + 1) {
            sum += v as u64;
        }
        if i >= r {
            sum -= src[i - r] as u64;
        }
    }
}

/// Horizontal pass of the coverage row through a rectangle `[r, n - r)`.
fn row_profile(n: usize, r: usize) -> Vec<u8> {
    let mut row = vec![0u8; n];
    row[r..n - r].fill(255);
    let mut out = vec![0u8; n];
    box_pass(&row, &mut out, r);
    out
}

fn build_mask_rounded(g: &ShadowGeom, r: usize) -> Vec<u8> {
    let (mw, mh) = (g.mw, g.mh);
    let mut mask = vec![0u8; mw * mh];
    let spread = g.grow - r as i32;
    let shape = Rectangle::from_coords(
        spread,
        spread,
        (mw as i32 - spread).max(spread),
        (mh as i32 - spread).max(spread),
    );
    let corner = effective_radius(shape, g.corner.saturating_add(spread.max(0) as u32));
    for y in 0..mh as i32 {
        if let Some((x0, x1)) = rounded_row_span(shape, corner, y) {
            let row = y as usize * mw;
            for x in x0..x1 {
                mask[row + x as usize] = 255;
            }
        }
    }
    if r == 0 {
        return mask;
    }
    let mut tmp = vec![0u8; mw * mh];
    let mut row = vec![0u8; mw];
    let mut out = vec![0u8; mw];
    for y in 0..mh {
        let base = y * mw;
        row.copy_from_slice(&mask[base..base + mw]);
        box_pass(&row, &mut out, r);
        tmp[base..base + mw].copy_from_slice(&out);
    }
    let mut col = vec![0u8; mh];
    let mut col_out = vec![0u8; mh];
    for x in 0..mw {
        for y in 0..mh {
            col[y] = tmp[y * mw + x];
        }
        box_pass(&col, &mut col_out, r);
        for y in 0..mh {
            mask[y * mw + x] = col_out[y];
        }
    }
    mask
}

fn build_mask(g: &ShadowGeom, r: usize) -> Vec<u8> {
    if g.corner > 0 {
        return build_mask_rounded(g, r);
    }
    let (mw, mh) = (g.mw, g.mh);
    let mut mask = vec![0u8; mw * mh];
    let profile = row_profile(mw, r);
    for y in r..mh - r {
        mask[y * mw..(y + 1) * mw].copy_from_slice(&profile);
    }
    let mut col = vec![0u8; mh];
    let mut out = vec![0u8; mh];
    for x in 0..mw {
        for y in 0..mh {
            col[y] = mask[y * mw + x];
        }
        box_pass(&col, &mut out, r);
        for y in 0..mh {
            mask[y * mw + x] = out[y];
        }
    }
    mask
}

struct CacheEntry {
    key: (u32, u32, u32, u32, u32),
    mask: Vec<u8>,
    last: u64,
}

/// LRU of uncoloured shadow masks keyed by `(w, h, spread, radius)`.
pub struct ShadowCache {
    budget: usize,
    used: usize,
    tick: u64,
    entries: Vec<CacheEntry>,
}

impl Default for ShadowCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ShadowCache {
    pub const DEFAULT_BUDGET: usize = 16 * 1024 * 1024;

    pub fn new() -> Self {
        Self::with_budget(Self::DEFAULT_BUDGET)
    }

    pub fn with_budget(budget: usize) -> Self {
        Self { budget, used: 0, tick: 0, entries: Vec::new() }
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    pub fn bytes(&self) -> usize {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn lookup(&mut self, g: &ShadowGeom, r: usize, k: &mut Counters) -> usize {
        self.tick += 1;
        if let Some(i) = self.entries.iter().position(|e| e.key == g.key) {
            self.entries[i].last = self.tick;
            k.shadow_hits += 1;
            return i;
        }
        let bytes = g.mw * g.mh;
        while self.used + bytes > self.budget {
            let Some(i) = (0..self.entries.len()).min_by_key(|&i| self.entries[i].last) else { break };
            self.used -= self.entries.swap_remove(i).mask.len();
        }
        k.shadow_builds += 1;
        self.used += bytes;
        self.entries.push(CacheEntry { key: g.key, mask: build_mask(g, r), last: self.tick });
        self.entries.len() - 1
    }

    /// Paint the shadow of `window` (offset applied, own footprint knocked out).
    pub fn paint(&mut self, cv: &mut Canvas<'_>, window: Rectangle, s: &ShadowSpec) {
        self.paint_rounded(cv, window, s, 0);
    }

    pub fn paint_rounded(
        &mut self,
        cv: &mut Canvas<'_>,
        window: Rectangle,
        s: &ShadowSpec,
        corner_radius: u32,
    ) {
        let Some(g) = shadow_geom(window, s, corner_radius) else { return };
        let ext = Rectangle::from_coords(g.origin.x, g.origin.y, g.origin.x + g.mw as i32, g.origin.y + g.mh as i32);
        let Some(area) = ext.intersect(cv.clip) else { return };
        let r = s.radius as usize;
        let color = px(s.color);
        let ca = s.color.a as u32;
        let effective_corner = g.corner as i32;
        let emit = |cv: &mut Canvas<'_>, y: i32, cov: &dyn Fn(usize) -> u8| {
            for x in area.min.x..area.max.x {
                if rounded_contains_pixel(window, effective_corner, x, y) {
                    continue;
                }
                let a = (cov((x - g.origin.x) as usize) as u32 * ca + 127) / 255;
                if a != 0 {
                    let i = cv.index(x, y);
                    cv.put_px(i, color.with_alpha(a as u8));
                }
            }
        };
        let bytes = g.mw.checked_mul(g.mh);
        if bytes.is_some_and(|b| b <= self.budget) {
            let i = self.lookup(&g, r, cv.counters);
            let mask = std::mem::take(&mut self.entries[i].mask);
            for y in area.min.y..area.max.y {
                let row = &mask[(y - g.origin.y) as usize * g.mw..];
                emit(cv, y, &|mx| row[mx]);
            }
            self.entries[i].mask = mask;
        } else {
            // Streamed: a blurred rectangle is the row profile times the column run length.
            cv.counters.shadow_builds += 1;
            let profile = row_profile(g.mw, r);
            let d = 2 * r as u64 + 1;
            let (lo, hi) = (r as i64, (g.mh - r) as i64);
            for y in area.min.y..area.max.y {
                let my = (y - g.origin.y) as i64;
                let run = ((my + r as i64 + 1).min(hi) - (my - r as i64).max(lo)).max(0) as u64;
                emit(cv, y, &|mx| ((profile[mx] as u64 * run + d / 2) / d) as u8);
            }
        }
    }
}

/// Opaque scene base.
pub enum Backdrop<'a> {
    Solid(Px),
    /// Screen-sized opaque raster (e.g. the fitted wallpaper), copied by rows.
    Raster(&'a Image),
}

/// Caller-supplied painter for a body or overlay.
pub type PaintFn<'a> = &'a mut dyn FnMut(&mut Canvas<'_>);

pub enum BodySource<'a> {
    /// Straight-alpha tile placed at the body's top-left.
    Tile(&'a Image),
    /// Paints in screen coordinates; the canvas is clipped to the body.
    Paint(PaintFn<'a>),
}

/// A window body rendered as one isolated layer at `opacity` percent.
pub struct BodyLayer<'a> {
    pub rect: Rectangle,
    pub opacity: u8,
    pub corner_radius: i32,
    pub source: BodySource<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bevel {
    pub highlight: Px,
    pub shadow: Px,
    pub thickness: i32,
}

/// Everything one visible window contributes, back to front.
pub struct WindowLayers<'a> {
    pub outer: Rectangle,
    pub inner: Rectangle,
    pub border: Px,
    /// Outer corner radius (configured, clamped by the layer).
    pub corner_radius: u32,
    pub bevel: Option<Bevel>,
    /// Titlebar strip inside the border area, painted over the border.
    pub title: Option<(Rectangle, Px)>,
    pub shadow: Option<ShadowSpec>,
    pub body: BodyLayer<'a>,
}

/// One ordered display-list operation.
pub enum Layer<'a> {
    Backdrop(Backdrop<'a>),
    Shadow { window: Rectangle, spec: ShadowSpec, corner_radius: u32 },
    Border {
        outer: Rectangle,
        inner: Rectangle,
        color: Px,
        outer_radius: i32,
        inner_radius: i32,
        bevel: Option<Bevel>,
    },
    Fill { rect: Rectangle, color: Px },
    Body(BodyLayer<'a>),
    Frame { rect: Rectangle, thickness: i32, color: Px },
    Overlay { rect: Rectangle, paint: PaintFn<'a> },
    Pointer { at: Point, image: &'a Image },
}

/// Collects a scene and emits it in the fixed order backdrop → windows
/// (bottom first: shadow, border, title, body) → sweep → menu → pointer.
pub struct DisplayList<'a> {
    backdrop: Backdrop<'a>,
    windows: Vec<WindowLayers<'a>>,
    sweep: Option<(Rectangle, i32, Px)>,
    menu: Option<(Rectangle, PaintFn<'a>)>,
    pointer: Option<(Point, &'a Image)>,
}

impl<'a> DisplayList<'a> {
    pub fn new(backdrop: Backdrop<'a>) -> Self {
        Self { backdrop, windows: Vec::new(), sweep: None, menu: None, pointer: None }
    }

    /// Append the next window up in Z order.
    pub fn window(&mut self, w: WindowLayers<'a>) {
        self.windows.push(w);
    }

    pub fn sweep(&mut self, rect: Rectangle, thickness: i32, color: Px) {
        self.sweep = Some((rect, thickness, color));
    }

    pub fn menu(&mut self, rect: Rectangle, paint: PaintFn<'a>) {
        self.menu = Some((rect, paint));
    }

    pub fn pointer(&mut self, at: Point, image: &'a Image) {
        self.pointer = Some((at, image));
    }

    pub fn into_layers(self) -> Vec<Layer<'a>> {
        let mut out = Vec::with_capacity(2 + self.windows.len() * 4 + 3);
        out.push(Layer::Backdrop(self.backdrop));
        for w in self.windows {
            if let Some(spec) = w.shadow {
                out.push(Layer::Shadow {
                    window: w.outer,
                    spec,
                    corner_radius: w.corner_radius,
                });
            }
            let outer_radius = effective_radius(w.outer, w.corner_radius);
            let inner_radius = (outer_radius - (w.outer.min.y - w.inner.min.y).max(0)).max(0);
            out.push(Layer::Border {
                outer: w.outer,
                inner: w.inner,
                color: w.border,
                outer_radius,
                inner_radius,
                bevel: w.bevel,
            });
            if let Some((rect, color)) = w.title {
                out.push(Layer::Fill { rect, color });
            }
            out.push(Layer::Body(w.body));
        }
        if let Some((rect, thickness, color)) = self.sweep {
            out.push(Layer::Frame { rect, thickness, color });
        }
        if let Some((rect, paint)) = self.menu {
            out.push(Layer::Overlay { rect, paint });
        }
        if let Some((at, image)) = self.pointer {
            out.push(Layer::Pointer { at, image });
        }
        out
    }
}

/// Thin software compositor: one reusable body scratch, the shadow cache
/// and counters.
pub struct Compositor {
    scratch: Image,
    shadows: ShadowCache,
    glyphs: Glyphs,
    pub counters: Counters,
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compositor {
    pub fn new() -> Self {
        Self::with_shadow_budget(ShadowCache::DEFAULT_BUDGET)
    }

    pub fn with_shadow_budget(budget: usize) -> Self {
        Self {
            scratch: Image { width: 0, height: 0, pixels: Vec::new() },
            shadows: ShadowCache::with_budget(budget),
            glyphs: Glyphs::new(),
            counters: Counters::default(),
        }
    }

    pub fn shadow_cache(&self) -> &ShadowCache {
        &self.shadows
    }

    /// Pixels the body scratch can hold without growing.
    pub fn scratch_capacity(&self) -> usize {
        self.scratch.pixels.capacity()
    }

    /// A clipped canvas over a screen frame.
    pub fn canvas<'a>(&'a mut self, frame: &'a mut Image, clip: Rectangle) -> Canvas<'a> {
        Canvas::new(frame, Point::new(0, 0), clip, &mut self.counters, &mut self.glyphs)
    }

    /// Paint ordered ornament quads into `frame`, clipped to `clip`.
    pub fn paint_ornament_quads(
        &mut self,
        frame: &mut Image,
        clip: Rectangle,
        quads: &[OrnamentQuad],
    ) {
        if quads.is_empty() {
            return;
        }
        self.canvas(frame, clip).paint_ornament_quads(quads);
    }

    pub fn render(&mut self, frame: &mut Image, list: DisplayList<'_>) {
        let all = image_bounds(frame, Point::new(0, 0));
        self.render_clipped(frame, all, list);
    }

    /// Repaint only `clip` (e.g. a [`damage`] rectangle).
    pub fn render_clipped(&mut self, frame: &mut Image, clip: Rectangle, list: DisplayList<'_>) {
        for layer in list.into_layers() {
            self.paint_layer(frame, clip, layer);
        }
    }

    pub fn paint_layer(&mut self, frame: &mut Image, clip: Rectangle, layer: Layer<'_>) {
        let mut cv = Canvas::new(frame, Point::new(0, 0), clip, &mut self.counters, &mut self.glyphs);
        match layer {
            Layer::Backdrop(Backdrop::Solid(c)) => cv.fill(clip, c.with_alpha(255)),
            Layer::Backdrop(Backdrop::Raster(src)) => {
                let Some(r) = image_bounds(src, Point::new(0, 0)).intersect(cv.clip) else { return };
                let sw = src.width as usize;
                for y in r.min.y..r.max.y {
                    let s0 = y as usize * sw + r.min.x as usize;
                    let d0 = cv.index(r.min.x, y);
                    cv.img.pixels[d0..d0 + r.dx() as usize].copy_from_slice(&src.pixels[s0..s0 + r.dx() as usize]);
                }
            }
            Layer::Shadow { window, spec, corner_radius } => {
                self.shadows.paint_rounded(&mut cv, window, &spec, corner_radius)
            }
            Layer::Border { outer, inner, color, outer_radius, inner_radius, bevel } => match bevel {
                Some(b) => cv.border_beveled(
                    outer,
                    outer_radius,
                    inner,
                    inner_radius,
                    b.thickness,
                    color,
                    b.highlight,
                    b.shadow,
                ),
                None => cv.border_rounded(outer, outer_radius, inner, inner_radius, color),
            },
            Layer::Fill { rect, color } => cv.fill(rect, color),
            Layer::Frame { rect, thickness, color } => cv.frame(rect, thickness, color),
            Layer::Overlay { rect, paint } => {
                cv.clip = rect.intersect(cv.clip).unwrap_or(EMPTY);
                paint(&mut cv);
            }
            Layer::Pointer { at, image } => cv.blit(image, at),
            Layer::Body(body) => {
                let p = body.opacity.min(100);
                let Some(area) = body.rect.intersect(cv.clip) else { return };
                if p == 0 {
                    return;
                }
                if p == 100 {
                    cv.counters.direct_bodies += 1;
                    cv.clip = area;
                    cv.set_clip_shape(body.rect, body.corner_radius);
                    match body.source {
                        BodySource::Tile(t) => cv.blit(t, body.rect.min),
                        BodySource::Paint(f) => f(&mut cv),
                    }
                    return;
                }
                cv.counters.layered_bodies += 1;
                let n = area.dx() as usize * area.dy() as usize;
                let s = &mut self.scratch;
                s.pixels.clear();
                if s.pixels.capacity() < n {
                    cv.counters.scratch_allocs += 1;
                    s.pixels.reserve_exact(n);
                }
                s.pixels.resize(n, Px::TRANSPARENT);
                s.width = area.dx() as u32;
                s.height = area.dy() as u32;
                {
                    let mut layer = Canvas::new(s, area.min, area, cv.counters, cv.glyphs);
                    layer.set_clip_shape(body.rect, body.corner_radius);
                    match body.source {
                        BodySource::Tile(t) => layer.blit(t, body.rect.min),
                        BodySource::Paint(f) => f(&mut layer),
                    }
                }
                cv.clip = area;
                cv.blit_scaled(s, area.min, p);
            }
        }
    }
}
