//! libframe for samterm, laid out by `r9_draw::frame` (the frame acme uses)
//! and painted into a [`Gfx`] image.  It keeps libframe's contract: a
//! frame holds only the characters that fit in `maxlines`, reports
//! `lastlinefull` and `nlines`, keeps `nchars` across `frclear` (flprepare
//! relies on that), and draws selections, newlines to the line's end, and
//! the tick as libframe does.

use r9_draw::frame::{Frame as Layout, FrameLine};
use r9_draw::geom::Point;

use super::gfx::{Canvas, Gfx, ImgId, Rect};

pub const BACK: usize = 0;
pub const HIGH: usize = 1;
pub const BORD: usize = 2;
pub const TEXT: usize = 3;
pub const HTEXT: usize = 4;
pub const NCOL: usize = 5;
const FRTICKW: i32 = 3;

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub r: Rect,
    pub entire: Rect,
    pub b: Option<ImgId>,
    pub cols: [u32; NCOL],
    pub text: Vec<char>,
    pub nchars: usize,
    pub p0: usize,
    pub p1: usize,
    pub maxlines: usize,
    pub nlines: usize,
    pub lastlinefull: bool,
    pub maxtab: i32,
    pub ticked: bool,
    tickback: Option<Canvas>,
    pub fw: i32,
    pub fh: i32,
}

impl Frame {
    /// `frinit`.
    pub fn init(&mut self, r: Rect, fw: i32, fh: i32, b: Option<ImgId>, cols: Option<[u32; NCOL]>) {
        self.fw = fw.max(1);
        self.fh = fh.max(1);
        self.text.clear();
        self.nchars = 0;
        self.nlines = 0;
        self.p0 = 0;
        self.p1 = 0;
        self.lastlinefull = false;
        self.ticked = false;
        self.tickback = None;
        if let Some(c) = cols {
            self.cols = c;
        }
        self.setrects(r, b);
    }

    /// `frsetrects`.
    pub fn setrects(&mut self, r: Rect, b: Option<ImgId>) {
        self.b = b;
        self.entire = r;
        self.r = r;
        self.r.max.y -= r.dy().max(0) % self.fh;
        self.maxlines = (r.dy().max(0) / self.fh) as usize;
    }

    /// `frclear`: drop the boxes but, as libframe does, not `nchars`.
    pub fn clear(&mut self) {
        self.text.clear();
        self.ticked = false;
        self.tickback = None;
    }

    fn layout_of(&self, text: &[char]) -> Layout {
        let mut l = Layout::new(self.r, self.fh, self.fw);
        let s: String = text.iter().collect();
        l.insert(&s, 0);
        l
    }

    fn layout(&self) -> Layout {
        self.layout_of(&self.text)
    }

    /// How many of `text` fit, and the line index the end falls on.
    fn fit(&self, text: &[char]) -> usize {
        if text.is_empty() || self.maxlines == 0 {
            return 0;
        }
        let lines = self.layout_of(text).lines();
        if lines.len() > self.maxlines {
            return lines[self.maxlines].start;
        }
        text.len()
    }

    fn settle(&mut self) {
        let lines = if self.text.is_empty() { Vec::new() } else { self.layout().lines() };
        let (endline, endx) = match lines.last() {
            None => (0, 0),
            Some(_) if self.text.last() == Some(&'\n') => (lines.len(), 0),
            Some(l) => (lines.len() - 1, l.content_width()),
        };
        self.lastlinefull = endline >= self.maxlines && self.maxlines > 0;
        self.nlines = endline + (endx > 0) as usize;
    }

    /// `frinsert`: what no longer fits falls off the bottom.
    pub fn insert(&mut self, g: &mut Gfx, s: &[char], p0: usize) {
        if s.is_empty() || p0 > self.text.len() {
            return;
        }
        self.untick(g);
        let mut t = self.text[..p0].to_vec();
        t.extend_from_slice(s);
        t.extend_from_slice(&self.text[p0..]);
        let kept = self.fit(&t);
        t.truncate(kept);
        let n = s.len().min(kept.saturating_sub(p0));
        self.text = t;
        self.nchars = self.text.len();
        if self.p0 >= p0 {
            self.p0 += n;
        }
        self.p0 = self.p0.min(self.nchars);
        if self.p1 >= p0 {
            self.p1 += n;
        }
        self.p1 = self.p1.min(self.nchars);
        self.settle();
        self.redraw(g);
    }

    /// `frdelete`: the number of lines that went away.
    pub fn delete(&mut self, g: &mut Gfx, p0: usize, mut p1: usize) -> usize {
        if p0 >= self.nchars || p0 == p1 || self.b.is_none() {
            return 0;
        }
        p1 = p1.min(self.nchars).min(self.text.len());
        if p0 >= p1 {
            return 0;
        }
        self.untick(g);
        self.text.drain(p0..p1);
        if self.p1 > p1 {
            self.p1 -= p1 - p0;
        } else if self.p1 > p0 {
            self.p1 = p0;
        }
        if self.p0 > p1 {
            self.p0 -= p1 - p0;
        } else if self.p0 > p0 {
            self.p0 = p0;
        }
        self.nchars -= p1 - p0;
        let n = self.nlines;
        self.settle();
        self.redraw(g);
        n.saturating_sub(self.nlines)
    }

    /// `frptofchar`.
    pub fn ptofchar(&self, p: usize) -> Point {
        if self.text.is_empty() {
            return self.r.min;
        }
        let lines = self.layout().lines();
        let p = p.min(self.text.len());
        if p == self.text.len() && self.text.last() == Some(&'\n') {
            return Point::new(self.r.min.x, self.r.min.y + lines.len() as i32 * self.fh);
        }
        self.layout().ptofchar(p)
    }

    /// `frcharofpt`.
    pub fn charofpt(&self, pt: Point) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let lines = self.layout().lines();
        let y = pt.y - self.r.min.y;
        if y >= 0 && (y / self.fh) as usize >= lines.len() {
            return self.text.len();
        }
        self.layout().charofpt(pt).min(self.text.len())
    }

    fn untick(&mut self, g: &mut Gfx) {
        if self.ticked {
            let p = self.ptofchar(self.p0);
            self.tick(g, p, false);
        }
    }

    /// `frtick`.
    pub fn tick(&mut self, g: &mut Gfx, pt: Point, on: bool) {
        let Some(b) = self.b else { return };
        if self.ticked == on
            || !(self.r.contains(pt)
                || (pt.y >= self.r.min.y && pt.y < self.r.max.y && pt.x == self.r.max.x))
        {
            return;
        }
        let x = pt.x - 1;
        let mut r = Rect::from_coords(x, pt.y, x + FRTICKW, pt.y + self.fh);
        if r.max.x > self.r.max.x {
            r.max.x = self.r.max.x;
        }
        if on {
            self.tickback = g.get(b).read(r).map(|(rr, px)| Canvas { r: rr, pix: px });
            let c = self.cols[TEXT];
            g.fill(
                b,
                Rect::from_coords(x + FRTICKW / 2, pt.y, x + FRTICKW / 2 + 1, pt.y + self.fh),
                c,
            );
            g.fill(b, Rect::from_coords(x, pt.y, x + FRTICKW, pt.y + FRTICKW), c);
            g.fill(
                b,
                Rect::from_coords(x, pt.y + self.fh - FRTICKW, x + FRTICKW, pt.y + self.fh),
                c,
            );
        } else if let Some(tb) = self.tickback.take() {
            g.copy_canvas(b, &tb);
        }
        self.ticked = on;
    }

    /// `frdrawsel`.
    pub fn drawsel(&mut self, g: &mut Gfx, p0: usize, p1: usize, issel: bool) {
        self.untick(g);
        if p0 == p1 {
            let pt = self.ptofchar(p0);
            self.tick(g, pt, issel);
            return;
        }
        let (back, text) = if issel {
            (self.cols[HIGH], self.cols[HTEXT])
        } else {
            (self.cols[BACK], self.cols[TEXT])
        };
        self.paint(g, p0, p1, back, text);
    }

    /// `frdrawsel0`: the cells of `p0..p1`, newlines and wrapped line ends
    /// filled to the right edge.
    fn paint(&self, g: &mut Gfx, p0: usize, p1: usize, back: u32, text: u32) {
        let Some(b) = self.b else { return };
        if self.text.is_empty() {
            return;
        }
        let lines: Vec<FrameLine> = self.layout().lines();
        for (li, line) in lines.iter().enumerate() {
            if li >= self.maxlines {
                break;
            }
            if line.end <= p0 || line.start >= p1 {
                continue;
            }
            for span in &line.spans {
                let a = span.start.max(p0);
                let z = span.end.min(p1);
                if a >= z {
                    continue;
                }
                let is_tab = self.text.get(span.start) == Some(&'\t');
                let (x0, x1) = if is_tab {
                    (self.r.min.x + span.x, self.r.min.x + span.x + span.width)
                } else {
                    (
                        self.r.min.x + span.x + (a - span.start) as i32 * self.fw,
                        self.r.min.x + span.x + (z - span.start) as i32 * self.fw,
                    )
                };
                let cell = Rect::from_coords(x0, line.y, x1.min(self.r.max.x), line.y + self.fh);
                g.fill(b, cell, back);
                if !is_tab {
                    let s: String = self.text[a..z].iter().collect();
                    g.string(b, Point::new(x0, line.y), &s, text, cell);
                }
            }
            // A newline, or the rest of a line the text wrapped from.
            let ends_nl =
                line.end > line.content_end && self.text.get(line.content_end) == Some(&'\n');
            let tail = if ends_nl {
                line.content_end < p1 && line.content_end >= p0
            } else {
                line.end < p1 && line.end > p0
            };
            if tail {
                let x0 = self.r.min.x + line.content_width();
                g.fill(b, Rect::from_coords(x0, line.y, self.r.max.x, line.y + self.fh), back);
            }
        }
    }

    /// The whole frame as libframe leaves it: background, text, selection, tick.
    pub fn redraw(&mut self, g: &mut Gfx) {
        let Some(b) = self.b else { return };
        self.ticked = false;
        self.tickback = None;
        g.fill(b, self.r, self.cols[BACK]);
        let n = self.text.len();
        let (p0, p1) = (self.p0.min(n), self.p1.min(n));
        self.paint(g, 0, p0, self.cols[BACK], self.cols[TEXT]);
        self.paint(g, p0, p1, self.cols[HIGH], self.cols[HTEXT]);
        self.paint(g, p1, n, self.cols[BACK], self.cols[TEXT]);
        if p0 == p1 {
            let pt = self.ptofchar(p0);
            self.tick(g, pt, true);
        }
    }
}

impl Gfx {
    /// Put saved pixels back where they came from.
    pub fn copy_canvas(&mut self, dst: ImgId, c: &Canvas) {
        self.img(dst).blit(c.r, c, c.r.min);
        if dst == ImgId::Screen {
            let r = c.r;
            self.fill_dirty(r);
        }
    }

    fn fill_dirty(&mut self, r: Rect) {
        if let Some(r) = r.intersect(self.screen.r) {
            self.dirty = Some(match self.dirty {
                Some(d) => d.union(r),
                None => r,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::font::TermFont;
    use super::*;

    fn frame(lines: i32) -> (Frame, Gfx) {
        let mut g = Gfx::new(Rect::from_coords(0, 0, 200, 200), TermFont::builtin());
        let (fw, fh) = (g.font.width(), g.font.height());
        let mut f = Frame::default();
        f.init(
            Rect::from_coords(0, 0, 10 * fw, lines * fh + 3),
            fw,
            fh,
            Some(ImgId::Screen),
            Some([1, 2, 3, 4, 5]),
        );
        g.take_dirty();
        (f, g)
    }

    #[test]
    fn keeps_what_fits_and_reports_full_lines() {
        let (mut f, mut g) = frame(2);
        assert_eq!(f.maxlines, 2);
        let s: Vec<char> = "one\ntwo\nthree\n".chars().collect();
        f.insert(&mut g, &s, 0);
        assert_eq!(f.nchars, 8);
        assert!(f.lastlinefull);
        assert_eq!(f.nlines, 2);
        assert_eq!(f.delete(&mut g, 0, 4), 1);
        assert!(!f.lastlinefull);
        assert_eq!(f.text.iter().collect::<String>(), "two\n");
        f.clear();
        assert_eq!(f.nchars, 4, "frclear keeps nchars for flprepare");
    }

    #[test]
    fn selection_tracks_inserts_and_paints() {
        let (mut f, mut g) = frame(3);
        let s: Vec<char> = "abc".chars().collect();
        f.insert(&mut g, &s, 0);
        f.p0 = 1;
        f.p1 = 2;
        f.insert(&mut g, &['x'], 0);
        assert_eq!((f.p0, f.p1), (2, 3));
        f.drawsel(&mut g, 2, 3, true);
        let pt = f.ptofchar(2);
        assert_eq!(g.screen.get(pt.x + 1, pt.y + 1), Some(2));
        assert_eq!(f.charofpt(pt), 2);
        assert!(g.take_dirty().is_some());
    }
}
