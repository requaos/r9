//! Harvey `samterm/flayer.c` (layers of frames, front to back, partly
//! covered ones drawn off screen) and `scroll.c` (their scroll bars).

use r9_draw::geom::Point;

use super::frame::{BACK, BORD, Frame, HIGH, NCOL, TEXT};
use super::gfx::{self, Gfx, ImgId, Rect, WHITE, mix};
use super::io::{Io, T};
use super::{CLICKTIME, FlId, Samterm};

pub const FLMARGIN: i32 = 4;
pub const FLSCROLLWID: i32 = 12;
pub const FLGAP: i32 = 4;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum Vis {
    #[default]
    None,
    Some,
    All,
}

#[derive(Clone, Debug, Default)]
pub struct Flayer {
    pub f: Frame,
    pub origin: i64,
    pub p0: i64,
    pub p1: i64,
    pub click: u32,
    /// `textfn != 0`: the layer is in use.
    pub textfn: bool,
    pub user0: i32,
    pub entire: Rect,
    pub scroll: Rect,
    pub lastsr: Rect,
    pub visible: Vis,
}

const DPALEYELLOW: u32 = 0xFFFFAA;
const DDARKYELLOW: u32 = 0xEEEE9E;
const DYELLOWGREEN: u32 = 0x99994C;
const DPALEBLUEGREEN: u32 = 0xAAFFFF;
const DPALEGREYGREEN: u32 = 0x9EEEEE;
const DPURPLEBLUE: u32 = 0x8888CC;

fn rect_x_rect(r: Rect, s: Rect) -> bool {
    r.min.x < s.max.x && s.min.x < r.max.x && r.min.y < s.max.y && s.min.y < r.max.y
}

/// `scrpos`: where the thumb sits for `p0..p1` of `tot`.
pub fn scrpos(r: Rect, mut p0: i64, mut p1: i64, mut tot: i64) -> Rect {
    let mut q = r;
    let h = (q.max.y - q.min.y) as i64;
    if tot == 0 {
        return q;
    }
    if tot > 1024 * 1024 {
        tot >>= 10;
        p0 >>= 10;
        p1 >>= 10;
    }
    if p0 > 0 {
        q.min.y += (h * p0 / tot) as i32;
    }
    if p1 < tot {
        q.max.y -= (h * (tot - p1) / tot) as i32;
    }
    if q.max.y < q.min.y + 2 {
        if q.min.y + 2 <= r.max.y {
            q.max.y = q.min.y + 2;
        } else {
            q.min.y = q.max.y - 2;
        }
    }
    q
}

fn region(a: usize, b: usize) -> i32 {
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

impl<I: Io> Samterm<I> {
    fn fr<R>(&mut self, l: FlId, op: impl FnOnce(&mut Frame, &mut Gfx) -> R) -> R {
        let Samterm { texts, g, .. } = self;
        op(&mut texts[l.0].as_mut().expect("text").l[l.1].f, g)
    }

    pub fn fr_delete(&mut self, l: FlId, p0: usize, p1: usize) -> usize {
        self.fr(l, |f, g| f.delete(g, p0, p1))
    }

    pub fn fr_insert(&mut self, l: FlId, s: &[char], p0: usize) {
        self.fr(l, |f, g| f.insert(g, s, p0));
    }

    pub fn flrefresh_pub(&mut self, l: FlId, r: Rect) {
        self.flrefresh_top(l, r);
    }

    pub fn flstart(&mut self, r: Rect) {
        self.ldrect = r;
        self.maincols =
            [mix(DPALEYELLOW, WHITE), DDARKYELLOW, DYELLOWGREEN, gfx::BLACK, gfx::BLACK];
        self.cmdcols =
            [mix(DPALEBLUEGREEN, WHITE), DPALEGREYGREEN, DPURPLEBLUE, gfx::BLACK, gfx::BLACK];
    }

    pub fn flnew(&mut self, l: FlId, u0: i32) {
        let fl = self.flm(l);
        fl.textfn = true;
        fl.user0 = u0;
        fl.lastsr = Rect::default();
        self.llinsert(l);
    }

    pub fn flrect(&mut self, l: FlId, r: Rect) -> Rect {
        let mut r = r.intersect(self.ldrect).unwrap_or(r);
        let fl = self.flm(l);
        fl.entire = r;
        fl.scroll = r.inset(FLMARGIN);
        let x = r.min.x + FLMARGIN + FLSCROLLWID + (FLGAP - FLMARGIN);
        r.min.x = x;
        fl.scroll.max.x = x;
        r
    }

    pub fn flinit(&mut self, l: FlId, r: Rect, cols: [u32; NCOL]) {
        self.lldelete(l);
        self.llinsert(l);
        let fl = self.flm(l);
        fl.visible = super::flayer::Vis::All;
        fl.origin = 0;
        fl.p0 = 0;
        fl.p1 = 0;
        let fr = self.flrect(l, r).inset(FLMARGIN);
        let (fw, fh) = (self.g.font.width(), self.g.font.height());
        let maxtab = self.maxtab * fw;
        self.fr(l, |f, _| {
            f.init(fr, fw, fh, Some(ImgId::Screen), Some(cols));
            f.maxtab = maxtab;
        });
        self.newvisibilities(true);
        let entire = self.fl(l).entire;
        self.g.fill(ImgId::Screen, entire, cols[BACK]);
        self.scrdraw(l, 0);
        self.flborder(l, false);
    }

    pub fn flclose(&mut self, l: FlId) {
        let v = self.fl(l).visible;
        let entire = self.fl(l).entire;
        if v == Vis::All {
            self.g.fill(ImgId::Screen, entire, WHITE);
        } else if v == Vis::Some {
            if self.fl(l).f.b.is_none() {
                let b = self.g.alloc(entire, WHITE);
                self.flm(l).f.b = Some(b);
            }
            let b = self.fl(l).f.b.unwrap();
            self.g.fill(b, entire, WHITE);
            self.flrefresh_top(l, entire);
        }
        self.fr(l, |f, _| f.clear());
        self.lldelete(l);
        if let Some(b) = self.fl(l).f.b
            && self.fl(l).visible != Vis::All
        {
            self.g.free(b);
        }
        self.flm(l).textfn = false;
        self.newvisibilities(true);
    }

    pub fn flborder(&mut self, l: FlId, wide: bool) {
        if self.flprepare(l) {
            let fl = self.fl(l);
            let (b, entire, cols) = (fl.f.b.unwrap(), fl.entire, fl.f.cols);
            self.g.border(b, entire, FLMARGIN, cols[BACK]);
            self.g.border(b, entire, if wide { FLMARGIN } else { 1 }, cols[BORD]);
            if self.fl(l).visible == Vis::Some {
                self.flrefresh_top(l, entire);
            }
        }
    }

    pub fn flwhich(&self, p: Point) -> Option<FlId> {
        if p.x == 0 && p.y == 0 {
            return self.llist.first().copied();
        }
        self.llist.iter().copied().find(|&l| self.fl(l).entire.contains(p))
    }

    pub fn flupfront(&mut self, l: FlId) {
        let v = self.fl(l).visible;
        self.lldelete(l);
        self.llinsert(l);
        if v != Vis::All {
            self.newvisibilities(false);
        }
    }

    /// `newvisibilities`: with `redraw` false this is a flupfront, and
    /// layers becoming partly covered need no redraw.
    pub fn newvisibilities(&mut self, redraw: bool) {
        for i in 0..self.llist.len() {
            let l = self.llist[i];
            self.flm(l).lastsr = Rect::default();
            let ov = self.fl(l).visible;
            let nv = self.visibility(l);
            self.flm(l).visible = nv;
            match (ov, nv) {
                (Vis::Some, Vis::None) | (Vis::All, Vis::None) | (Vis::All, Vis::Some) => {
                    if ov == Vis::Some
                        && let Some(b) = self.fl(l).f.b
                    {
                        self.g.free(b);
                    }
                    self.flm(l).f.b = None;
                    self.fr(l, |f, _| f.clear());
                }
                (Vis::Some, Vis::Some) | (Vis::None, Vis::Some) => {
                    if ov == Vis::None || (self.fl(l).f.b.is_none() && redraw) {
                        self.flprepare(l);
                    }
                    if let Some(b) = self.fl(l).f.b
                        && redraw
                    {
                        let entire = self.fl(l).entire;
                        self.flrefresh_top(l, entire);
                        self.g.free(b);
                        self.flm(l).f.b = None;
                        self.fr(l, |f, _| f.clear());
                    }
                }
                (Vis::Some, Vis::All) if self.fl(l).f.b.is_some() => {
                    let b = self.fl(l).f.b.unwrap();
                    let entire = self.fl(l).entire;
                    self.g.copy(ImgId::Screen, entire, b, entire.min);
                    self.g.free(b);
                    self.flm(l).f.b = Some(ImgId::Screen);
                }
                (Vis::Some, Vis::All) | (Vis::None, Vis::All) => {
                    self.flprepare(l);
                }
                _ => {}
            }
            if ov == Vis::None && nv != Vis::None {
                let tag = self.txr(l.0).tag;
                // flnewlyvisible: a halted host leaves nothing to fetch.
                let _ = self.hcheck(tag);
            }
        }
    }

    pub fn llinsert(&mut self, l: FlId) {
        self.llist.insert(0, l);
    }

    pub fn lldelete(&mut self, l: FlId) {
        let i = self.llist.iter().position(|&x| x == l).expect("lldelete");
        self.llist.remove(i);
    }

    pub fn flinsert(&mut self, l: FlId, s: &[char], p0: i64) {
        if self.flprepare(l) {
            let o = self.fl(l).origin;
            self.fr(l, |f, g| f.insert(g, s, (p0 - o).max(0) as usize));
            let tot = self.scrtotal(l);
            self.scrdraw(l, tot);
            if self.fl(l).visible == Vis::Some {
                let entire = self.fl(l).entire;
                self.flrefresh_top(l, entire);
            }
        }
    }

    pub fn fldelete(&mut self, l: FlId, p0: i64, p1: i64) {
        if self.flprepare(l) {
            let o = self.fl(l).origin;
            let p0 = (p0 - o).max(0) as usize;
            let p1 = (p1 - o).max(0) as usize;
            self.fr(l, |f, g| f.delete(g, p0, p1));
            let tot = self.scrtotal(l);
            self.scrdraw(l, tot);
            if self.fl(l).visible == Vis::Some {
                let entire = self.fl(l).entire;
                self.flrefresh_top(l, entire);
            }
        }
    }

    /// libframe `frselect`: sweep with the button that is down.
    fn frselect(&mut self, l: FlId) -> T<()> {
        let b = self.mouse.buttons;
        let mp = self.mouse.xy;
        self.fr(l, |f, g| {
            let (a, z) = (f.p0, f.p1);
            f.drawsel(g, a, z, false);
            let p = f.charofpt(mp);
            f.p0 = p;
            f.p1 = p;
            f.drawsel(g, p, p, true);
        });
        let p0 = self.fl(l).f.p0;
        let mut p1 = p0;
        let mut reg = 0;
        loop {
            let xy = self.mouse.xy;
            self.fr(l, |f, g| {
                let q = f.charofpt(xy);
                if p1 != q {
                    if reg != region(q, p0) {
                        if reg > 0 {
                            f.drawsel(g, p0, p1, false);
                        } else if reg < 0 {
                            f.drawsel(g, p1, p0, false);
                        }
                        p1 = p0;
                        reg = region(q, p0);
                        if reg == 0 {
                            f.drawsel(g, p0, p1, true);
                        }
                    }
                    if reg > 0 {
                        if q > p1 {
                            f.drawsel(g, p1, q, true);
                        } else if q < p1 {
                            f.drawsel(g, q, p1, false);
                        }
                    } else if reg < 0 {
                        if q > p1 {
                            f.drawsel(g, p1, q, false);
                        } else {
                            f.drawsel(g, q, p1, true);
                        }
                    }
                    p1 = q;
                }
                f.p0 = p0.min(p1);
                f.p1 = p0.max(p1);
            });
            self.io.flush(&mut self.g);
            self.getmouse()?;
            if self.mouse.buttons != b {
                break;
            }
        }
        Ok(())
    }

    /// `flselect`: true for a double click.
    pub fn flselect(&mut self, l: FlId) -> T<bool> {
        if self.fl(l).visible != Vis::All {
            self.flupfront(l);
        }
        self.frselect(l)?;
        let msec = self.mouse.msec;
        let fl = self.flm(l);
        let mut ret = false;
        if fl.f.p0 == fl.f.p1 {
            if msec.wrapping_sub(fl.click) < CLICKTIME && fl.f.p0 as i64 + fl.origin == fl.p0 {
                ret = true;
                fl.click = 0;
            } else {
                fl.click = msec;
            }
        } else {
            fl.click = 0;
        }
        fl.p0 = fl.f.p0 as i64 + fl.origin;
        fl.p1 = fl.f.p1 as i64 + fl.origin;
        Ok(ret)
    }

    pub fn flsetselect(&mut self, l: FlId, p0: i64, p1: i64) {
        self.flm(l).click = 0;
        if self.fl(l).visible == Vis::None || !self.flprepare(l) {
            let fl = self.flm(l);
            fl.p0 = p0;
            fl.p1 = p1;
            return;
        }
        self.flm(l).p0 = p0;
        self.flm(l).p1 = p1;
        let (fp0, fp1) = self.flfp0p1(l);
        self.fr(l, |f, g| {
            if fp0 == f.p0 && fp1 == f.p1 {
                return;
            }
            if fp1 <= f.p0 || fp0 >= f.p1 || f.p0 == f.p1 || fp0 == fp1 {
                let (a, z) = (f.p0, f.p1);
                f.drawsel(g, a, z, false);
                f.drawsel(g, fp0, fp1, true);
            } else {
                if fp0 < f.p0 {
                    let a = f.p0;
                    f.drawsel(g, fp0, a, true);
                } else if fp0 > f.p0 {
                    let a = f.p0;
                    f.drawsel(g, a, fp0, false);
                }
                if fp1 > f.p1 {
                    let z = f.p1;
                    f.drawsel(g, z, fp1, true);
                } else if fp1 < f.p1 {
                    let z = f.p1;
                    f.drawsel(g, fp1, z, false);
                }
            }
            f.p0 = fp0;
            f.p1 = fp1;
        });
        if self.fl(l).visible == Vis::Some {
            let entire = self.fl(l).entire;
            self.flrefresh_top(l, entire);
        }
    }

    pub fn flfp0p1(&self, l: FlId) -> (usize, usize) {
        let fl = self.fl(l);
        let n = fl.f.nchars as i64;
        let p0 = (fl.p0 - fl.origin).clamp(0, n);
        let p1 = (fl.p1 - fl.origin).clamp(0, n);
        (p0 as usize, p1 as usize)
    }

    pub fn flresize(&mut self, dr: Rect) -> T<()> {
        let old = self.ldrect;
        self.ldrect = dr;
        self.g.fill(ImgId::Screen, dr, WHITE);
        let fh = self.g.font.height();
        for i in 0..self.llist.len() {
            let l = self.llist[i];
            self.flm(l).lastsr = Rect::default();
            let e = self.fl(l).entire.sub_pt(old.min);
            let (ox, oy) = (old.dx().max(1), old.dy().max(1));
            let (nx, ny) = (dr.dx(), dr.dy());
            let mut r = Rect::from_coords(
                e.min.x * nx / ox,
                e.min.y * ny / oy,
                e.max.x * nx / ox,
                e.max.y * ny / oy,
            )
            .add_pt(dr.min);
            if self.fl(l).visible == Vis::Some
                && let Some(b) = self.fl(l).f.b
            {
                self.g.free(b);
                self.fr(l, |f, _| f.clear());
            }
            self.flm(l).f.b = None;
            if self.fl(l).visible != Vis::None {
                self.fr(l, |f, _| f.clear());
            }
            r = r.intersect(dr).expect("flresize");
            if r.max.x - r.min.x < 100 {
                r.min.x = dr.min.x;
            }
            if r.max.x - r.min.x < 100 {
                r.max.x = dr.max.x;
            }
            if r.max.y - r.min.y < 2 * FLMARGIN + fh {
                r.min.y = dr.min.y;
            }
            if r.max.y - r.min.y < 2 * FLMARGIN + fh {
                r.max.y = dr.max.y;
            }
            self.flm(l).visible = Vis::None;
            let fr = self.flrect(l, r).inset(FLMARGIN);
            self.fr(l, |f, _| f.setrects(fr, None));
        }
        self.newvisibilities(true);
        Ok(())
    }

    pub fn flprepare(&mut self, l: FlId) -> bool {
        if self.fl(l).visible == Vis::None {
            return false;
        }
        if self.fl(l).f.b.is_none() {
            let entire = self.fl(l).entire;
            let b = if self.fl(l).visible == Vis::All {
                ImgId::Screen
            } else {
                self.g.alloc(entire, 0)
            };
            self.flm(l).f.b = Some(b);
            let cols = self.fl(l).f.cols;
            self.g.fill(b, entire, cols[BACK]);
            let w = if self.llist.first() == Some(&l) { FLMARGIN } else { 1 };
            self.g.border(b, entire, w, cols[BORD]);
            let n = self.fl(l).f.nchars as i64;
            let (fw, fh) = (self.g.font.width(), self.g.font.height());
            let maxtab = self.maxtab * fw;
            self.fr(l, |f, _| {
                let r = f.entire;
                f.init(r, fw, fh, Some(b), None);
                f.maxtab = maxtab;
            });
            let r = self.gettext(l, n);
            self.fr(l, |f, g| {
                f.insert(g, &r, 0);
                let (a, z) = (f.p0, f.p1);
                f.drawsel(g, a, z, false);
            });
            let (p0, p1) = self.flfp0p1(l);
            self.fr(l, |f, g| {
                f.p0 = p0;
                f.p1 = p1;
                f.drawsel(g, p0, p1, true);
            });
            self.flm(l).lastsr = Rect::default();
            let tot = self.scrtotal(l);
            self.scrdraw(l, tot);
        }
        true
    }

    fn visibility(&mut self, l: FlId) -> Vis {
        let mut v = (false, false);
        let entire = self.fl(l).entire;
        self.flrefresh(l, entire, 0, true, &mut v);
        match v {
            (false, _) => Vis::None,
            (true, false) => Vis::All,
            _ => Vis::Some,
        }
    }

    fn flrefresh_top(&mut self, l: FlId, r: Rect) {
        let mut v = (false, false);
        self.flrefresh(l, r, 0, false, &mut v);
    }

    fn flrefresh(
        &mut self,
        l: FlId,
        mut r: Rect,
        mut i: usize,
        justvis: bool,
        v: &mut (bool, bool),
    ) {
        loop {
            let Some(&t) = self.llist.get(i) else { return };
            i += 1;
            if t == l {
                if !justvis
                    && let Some(b) = self.fl(l).f.b
                    && b != ImgId::Screen
                {
                    self.g.copy(ImgId::Screen, r, b, r.min);
                }
                v.0 = true;
                return;
            }
            let te = self.fl(t).entire;
            if !rect_x_rect(te, r) {
                continue;
            }
            if te.min.x > r.min.x {
                let mut s = r;
                s.max.x = te.min.x;
                self.flrefresh(l, s, i, justvis, v);
                r.min.x = te.min.x;
            }
            if te.min.y > r.min.y {
                let mut s = r;
                s.max.y = te.min.y;
                self.flrefresh(l, s, i, justvis, v);
                r.min.y = te.min.y;
            }
            if te.max.x < r.max.x {
                let mut s = r;
                s.min.x = te.max.x;
                self.flrefresh(l, s, i, justvis, v);
                r.max.x = te.max.x;
            }
            if te.max.y < r.max.y {
                let mut s = r;
                s.min.y = te.max.y;
                self.flrefresh(l, s, i, justvis, v);
            }
            // The rest of r is blocked by t.
            v.1 = true;
            return;
        }
    }

    // scroll.c

    fn scrtemps(&mut self) {
        if self.scrtmp.is_some() {
            return;
        }
        let h = self.g.screen.r.max.y.max(2048);
        self.scrtmp = Some(self.g.alloc(Rect::from_coords(0, 0, 32, h), 0));
        self.scrback = Some(self.g.alloc(Rect::from_coords(0, 0, 32, h), 0));
    }

    fn scrmark(&mut self, l: FlId, mut r: Rect) {
        r.max.x -= 1;
        if let Some(r) = r.intersect(self.fl(l).scroll) {
            let (b, c) = (self.fl(l).f.b.expect("scrmark: nil l->f.b"), self.fl(l).f.cols[HIGH]);
            self.g.fill(b, r, c);
        }
    }

    fn scrunmark(&mut self, l: FlId, r: Rect) {
        let s = self.fl(l).scroll;
        if let Some(r) = r.intersect(s) {
            let b = self.fl(l).f.b.expect("scrunmark: nil l->f.b");
            let sb = self.scrback.expect("scrback");
            self.g.copy(b, r, sb, Point::new(0, r.min.y - s.min.y));
        }
    }

    pub fn scrdraw(&mut self, l: FlId, tot: i64) {
        self.scrtemps();
        let fl = self.fl(l);
        let fb = fl.f.b.expect("scrdraw");
        let r = fl.scroll;
        let mut r1 = r;
        let b = if fl.visible == Vis::All {
            r1.min.x = 0;
            r1.max.x = r.dx();
            self.scrtmp.unwrap()
        } else {
            fb
        };
        let r2 = scrpos(r1, fl.origin, fl.origin + fl.f.nchars as i64, tot);
        if r2 != fl.lastsr {
            let cols = fl.f.cols;
            self.flm(l).lastsr = r2;
            self.g.fill(b, r1, cols[BORD]);
            self.g.fill(b, r2, cols[BACK]);
            let mut r3 = r1;
            r3.min.x = r3.max.x - 1;
            self.g.fill(b, r3, cols[BORD]);
            if b != fb {
                self.g.copy(fb, r, b, r1.min);
            }
        }
    }

    pub fn scroll(&mut self, l: FlId, mut but: i32) -> T<()> {
        let mut inside = false;
        let tot = self.scrtotal(l);
        let s = self.fl(l).scroll;
        let x = s.min.x + FLSCROLLWID / 2;
        let scr = scrpos(s, self.fl(l).origin, self.fl(l).origin + self.fl(l).f.nchars as i64, tot);
        let mut r = scr;
        let mut y = scr.min.y;
        let mut my = self.mouse.xy.y;
        self.scrtemps();
        let (sb, fb) = (self.scrback.unwrap(), self.fl(l).f.b.expect("scroll"));
        self.g.copy(sb, Rect::from_coords(0, 0, s.dx(), s.dy()), fb, s.min);
        let fh = self.g.font.height();
        loop {
            let oin = inside;
            inside = but > 3 || but == 2 || (x - self.mouse.xy.x).abs() <= FLSCROLLWID / 2;
            if oin && !inside {
                self.scrunmark(l, r);
            }
            if inside {
                self.scrmark(l, r);
                let oy = y;
                my = self.mouse.xy.y.clamp(s.min.y, s.max.y);
                let n = self.fl(l).f.nchars as i64;
                if but == 1 || but == 4 {
                    let c = self.fl(l).f.charofpt(Point::new(s.max.x, my)) as i64;
                    let p0 = self.fl(l).origin - c;
                    y = scrpos(s, p0, p0 + n, tot).min.y;
                } else if but == 2 {
                    y = my.min(s.max.y - 2);
                } else if but == 3 || but == 5 {
                    let c = self.fl(l).f.charofpt(Point::new(s.max.x, my)) as i64;
                    let p0 = self.fl(l).origin + c;
                    y = scrpos(s, p0, p0 + n, tot).min.y;
                }
                if y != oy {
                    self.scrunmark(l, r);
                    r = scr.add_pt(Point::new(0, y - scr.min.y));
                    self.scrmark(l, r);
                }
            }
            if !(but < 3 && self.button(but)?) {
                break;
            }
        }
        if inside {
            let h = (s.max.y - s.min.y) as i64;
            self.scrunmark(l, r);
            let mut p0 = 0;
            if but == 1 || but == 4 {
                but = 1;
                p0 = ((my - s.min.y) / fh + 1) as i64;
            } else if but == 2 {
                p0 = if tot > 1024 * 1024 {
                    ((tot >> 10) * (y - s.min.y) as i64 / h) << 10
                } else {
                    tot * (y - s.min.y) as i64 / h
                };
            } else if but == 3 || but == 5 {
                but = 3;
                let c = self.fl(l).f.charofpt(Point::new(s.max.x, my)) as i64;
                p0 = (self.fl(l).origin + c).min(tot);
            }
            self.scrorigin(l, but, p0)?;
        }
        Ok(())
    }
}

#[allow(dead_code)]
const _T: usize = TEXT;
