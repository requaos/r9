//! The little of libdraw samterm uses, over in-memory images: the window
//! (`screen`) and the off-screen images flayers draw into while partly
//! covered.  `draw` with a colour source is a fill; with an image source it
//! copies pixels.  What changes on the screen is tracked so a flush loads
//! only that rectangle into the rio window.

use r9_draw::geom::{Point, Rectangle};

use super::font::TermFont;

pub type Rect = Rectangle;

pub const WHITE: u32 = 0xFFFFFF;
pub const BLACK: u32 = 0x000000;
pub const RED: u32 = 0xFF0000;

/// `allocimagemix(c1, c3)` on a true-colour screen: c1 at 0x3F/0xFF over c3.
pub const fn mix(c1: u32, c3: u32) -> u32 {
    let mut out = 0;
    let mut sh = 0;
    while sh < 24 {
        let a = (c1 >> sh) & 0xFF;
        let b = (c3 >> sh) & 0xFF;
        let v = (a * 0x3F + b * (0xFF - 0x3F)) / 0xFF;
        out |= v << sh;
        sh += 8;
    }
    out
}

#[derive(Clone, Debug)]
pub struct Canvas {
    pub r: Rect,
    pub pix: Vec<u32>,
}

impl Canvas {
    pub fn new(r: Rect, c: u32) -> Self {
        let n = (r.dx().max(0) * r.dy().max(0)) as usize;
        Self { r, pix: vec![c; n] }
    }

    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        if x < self.r.min.x || y < self.r.min.y || x >= self.r.max.x || y >= self.r.max.y {
            return None;
        }
        Some(((y - self.r.min.y) * self.r.dx() + (x - self.r.min.x)) as usize)
    }

    pub fn get(&self, x: i32, y: i32) -> Option<u32> {
        self.idx(x, y).map(|i| self.pix[i])
    }

    pub fn set(&mut self, x: i32, y: i32, c: u32) {
        if let Some(i) = self.idx(x, y) {
            self.pix[i] = c;
        }
    }

    pub fn fill(&mut self, r: Rect, c: u32) {
        let Some(r) = r.intersect(self.r) else { return };
        for y in r.min.y..r.max.y {
            let row = ((y - self.r.min.y) * self.r.dx()) as usize;
            let a = row + (r.min.x - self.r.min.x) as usize;
            let b = row + (r.max.x - self.r.min.x) as usize;
            self.pix[a..b].fill(c);
        }
    }

    /// The pixels of `r` (clipped), row by row.
    pub fn read(&self, r: Rect) -> Option<(Rect, Vec<u32>)> {
        let r = r.intersect(self.r)?;
        let mut out = Vec::with_capacity((r.dx() * r.dy()) as usize);
        for y in r.min.y..r.max.y {
            let row = ((y - self.r.min.y) * self.r.dx()) as usize;
            let a = row + (r.min.x - self.r.min.x) as usize;
            out.extend_from_slice(&self.pix[a..a + r.dx() as usize]);
        }
        Some((r, out))
    }

    /// Copy `src` pixels, `src` placed so its `sp` lands on `r.min`.
    pub fn blit(&mut self, r: Rect, src: &Canvas, sp: Point) {
        let Some(r) = r.intersect(self.r) else { return };
        for y in r.min.y..r.max.y {
            for x in r.min.x..r.max.x {
                if let Some(c) = src.get(x - r.min.x + sp.x, y - r.min.y + sp.y) {
                    self.set(x, y, c);
                }
            }
        }
    }

    pub fn rgba(&self, r: Rect) -> Option<(Rect, Vec<u8>)> {
        let (r, px) = self.read(r)?;
        let mut out = Vec::with_capacity(px.len() * 4);
        for p in px {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xFF]);
        }
        Some((r, out))
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ImgId {
    Screen,
    Off(usize),
}

pub struct Gfx {
    pub screen: Canvas,
    pub offs: Vec<Option<Canvas>>,
    pub dirty: Option<Rect>,
    pub font: TermFont,
}

impl Gfx {
    pub fn new(r: Rect, font: TermFont) -> Self {
        Self { screen: Canvas::new(r, WHITE), offs: Vec::new(), dirty: None, font }
    }

    pub fn img(&mut self, id: ImgId) -> &mut Canvas {
        match id {
            ImgId::Screen => &mut self.screen,
            ImgId::Off(i) => self.offs[i].as_mut().expect("freed image"),
        }
    }

    pub fn get(&self, id: ImgId) -> &Canvas {
        match id {
            ImgId::Screen => &self.screen,
            ImgId::Off(i) => self.offs[i].as_ref().expect("freed image"),
        }
    }

    fn touch(&mut self, id: ImgId, r: Rect) {
        if id == ImgId::Screen
            && let Some(r) = r.intersect(self.screen.r)
        {
            self.dirty = Some(match self.dirty {
                Some(d) => d.union(r),
                None => r,
            });
        }
    }

    pub fn alloc(&mut self, r: Rect, c: u32) -> ImgId {
        let c = Canvas::new(r, c);
        if let Some(i) = self.offs.iter().position(|o| o.is_none()) {
            self.offs[i] = Some(c);
            return ImgId::Off(i);
        }
        self.offs.push(Some(c));
        ImgId::Off(self.offs.len() - 1)
    }

    pub fn free(&mut self, id: ImgId) {
        if let ImgId::Off(i) = id {
            self.offs[i] = None;
        }
    }

    pub fn fill(&mut self, id: ImgId, r: Rect, c: u32) {
        self.img(id).fill(r, c);
        self.touch(id, r);
    }

    /// `border(dst, r, w, colour, ZP)`.
    pub fn border(&mut self, id: ImgId, r: Rect, w: i32, c: u32) {
        let (a, b) = (r.min, r.max);
        self.fill(id, Rect::from_coords(a.x, a.y, b.x, a.y + w), c);
        self.fill(id, Rect::from_coords(a.x, b.y - w, b.x, b.y), c);
        self.fill(id, Rect::from_coords(a.x, a.y + w, a.x + w, b.y - w), c);
        self.fill(id, Rect::from_coords(b.x - w, a.y + w, b.x, b.y - w), c);
    }

    /// `draw(dst, r, src, nil, sp)` with an image source.
    pub fn copy(&mut self, dst: ImgId, r: Rect, src: ImgId, sp: Point) {
        if dst == src {
            let s = self.get(src).clone();
            self.img(dst).blit(r, &s, sp);
        } else {
            let s = std::mem::replace(self.img(src), Canvas::new(Rect::default(), 0));
            self.img(dst).blit(r, &s, sp);
            *self.img(src) = s;
        }
        self.touch(dst, r);
    }

    /// `stringbg` clipped to `clip`: the glyphs of `text` from `pt`.
    pub fn string(&mut self, id: ImgId, pt: Point, text: &str, c: u32, clip: Rect) {
        let w = self.font.width();
        let mut x = pt.x;
        let mut runs = Vec::new();
        for ch in text.chars() {
            for run in self.font.runs(ch).iter() {
                runs.push((x, *run));
            }
            x += w;
        }
        let img = self.img(id);
        for (x0, run) in runs {
            let r = Rect::from_coords(x0 + run.x0, pt.y + run.y, x0 + run.x1, pt.y + run.y + 1);
            if let Some(r) = r.intersect(clip) {
                img.fill(r, c);
            }
        }
        self.touch(id, Rect::from_coords(pt.x, pt.y, x, pt.y + self.font.height()));
    }

    pub fn take_dirty(&mut self) -> Option<Rect> {
        self.dirty.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_like_allocimagemix() {
        assert_eq!(mix(0xFFFFAA, WHITE), 0xFFFFEA);
        assert_eq!(mix(0xAAFFFF, WHITE), 0xEAFFFF);
    }

    #[test]
    fn copies_and_tracks_damage() {
        let mut g = Gfx::new(Rect::from_coords(0, 0, 20, 20), TermFont::builtin());
        let off = g.alloc(Rect::from_coords(5, 5, 10, 10), RED);
        g.take_dirty();
        g.copy(ImgId::Screen, Rect::from_coords(5, 5, 10, 10), off, Point::new(5, 5));
        assert_eq!(g.screen.get(7, 7), Some(RED));
        assert_eq!(g.screen.get(4, 4), Some(WHITE));
        assert_eq!(g.take_dirty(), Some(Rect::from_coords(5, 5, 10, 10)));
    }
}
