//! Plan 9 libmemdraw geometry: lines, polygons, ellipses and arcs.
//!
//! A port of Harvey `sys/src/libmemdraw/{line,poly,fillpoly,ellipse,arc}.c`
//! with libdraw `icossin.c`/`icossin2.c` and libc `port/qsort.c` (whose
//! unstable order decides ties).  Every primitive reduces to rectangle
//! draws through an opaque mask, handed to a [`Sink`] as
//! `memdraw(dst, r, src, sp, memopaque, sp, op)`.  Draws that Harvey makes
//! through a GREY1 mask (end discs, brushed ellipses, arcs) are split into
//! mask runs: set bits draw with `op`, clear bits draw with `Clear` when
//! `op` lacks `DoutS`, since libmemdraw zeroes those pixels (draw.c
//! boolcalc1011/236789, alphacalc2810/3679).
//!
//! `long` is 64 bits, as on Harvey amd64.  `int` products that overflow in
//! C are computed in `i64` here; the device refuses inputs that large.
//!
//! [`Sink::work`] lets a caller meter a primitive before running it: the
//! geometry reports its inner-loop steps (scan rows times active edges,
//! mask pixels, brush pixels) and stops as soon as the sink says so.  The
//! default never stops, so the drawing itself is unchanged.
//!
//! This file is shared byte for byte by the kernel (`port/src/devdraw/`)
//! and the r9term oracle (`r9term-draw/src/`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use core::cmp::Ordering;

/// draw.h `ICOSSCALE`.
pub const ICOSSCALE: i32 = 1024;
/// draw.h line ends.
pub const END_SQUARE: i32 = 0;
pub const END_DISC: i32 = 1;
pub const END_ARROW: i32 = 2;
pub const END_MASK: i32 = 0x1F;
/// draw.h compositing operators used here.
pub const OP_CLEAR: u8 = 0;
pub const OP_DOUTS: u8 = 1;
pub const OP_S: u8 = 10;
/// The largest internal GREY1 mask (brush, disc, arc) in pixels; larger
/// masks are skipped, as Harvey skips them when `allocmemimage` fails.
pub const MAX_MASK_PIXELS: usize = 16 << 20;

const ARROW1: i64 = 8;
const ARROW2: i64 = 10;
const ARROW3: i64 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

pub const fn pt(x: i32, y: i32) -> Pt {
    Pt { x, y }
}

impl Pt {
    fn add(self, o: Pt) -> Pt {
        pt(self.x.wrapping_add(o.x), self.y.wrapping_add(o.y))
    }

    fn sub(self, o: Pt) -> Pt {
        pt(self.x.wrapping_sub(o.x), self.y.wrapping_sub(o.y))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub min: Pt,
    pub max: Pt,
}

impl Rect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect { min: pt(x0, y0), max: pt(x1, y1) }
    }

    pub const fn is_empty(&self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    fn sub(self, d: Pt) -> Rect {
        Rect { min: self.min.sub(d), max: self.max.sub(d) }
    }

    fn add(self, d: Pt) -> Rect {
        Rect { min: self.min.add(d), max: self.max.add(d) }
    }

    fn dx(&self) -> i32 {
        self.max.x.wrapping_sub(self.min.x)
    }

    fn dy(&self) -> i32 {
        self.max.y.wrapping_sub(self.min.y)
    }
}

/// libdraw `rectclip`: false when `r` and `b` do not overlap.
pub fn rectclip(r: &mut Rect, b: Rect) -> bool {
    if !(r.min.x < b.max.x && b.min.x < r.max.x && r.min.y < b.max.y && b.min.y < r.max.y) {
        return false;
    }
    r.min.x = r.min.x.max(b.min.x);
    r.min.y = r.min.y.max(b.min.y);
    r.max.x = r.max.x.min(b.max.x);
    r.max.y = r.max.y.min(b.max.y);
    true
}

/// The destination geometry a primitive draws into: `dst->r`, `dst->clipr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dst {
    pub rect: Rect,
    pub clipr: Rect,
}

/// The source geometry `memimageline` clips against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Src {
    pub rect: Rect,
    pub clipr: Rect,
    pub repl: bool,
}

/// Receives `memdraw(dst, r, src, sp, memopaque, sp, op)`; `r` is non-empty
/// and already clipped to the primitive's [`Dst`].
pub trait Sink {
    fn draw(&mut self, r: Rect, sp: Pt, op: u8);

    /// `steps` inner-loop iterations are about to run; false stops the
    /// primitive where it stands.
    fn work(&mut self, _steps: u64) -> bool {
        true
    }
}

fn area(r: Rect) -> u64 {
    u64::from(r.dx().max(0) as u32) * u64::from(r.dy().max(0) as u32)
}

/// Paints a GREY1 [`Bits`] while charging every pixel to an outer sink.
struct Charged<'a> {
    bits: &'a mut Bits,
    outer: &'a mut dyn Sink,
}

impl Sink for Charged<'_> {
    fn draw(&mut self, r: Rect, sp: Pt, op: u8) {
        if self.outer.work(area(r)) {
            self.bits.draw(r, sp, op);
        }
    }

    fn work(&mut self, steps: u64) -> bool {
        self.outer.work(steps)
    }
}

/// The destination half of libmemdraw `drawclip` (draw.c 234-246).
fn draw(s: &mut dyn Sink, dst: &Dst, mut r: Rect, sp: Pt, op: u8) {
    if r.is_empty() {
        return;
    }
    let rmin = r.min;
    if !rectclip(&mut r, dst.rect) || !rectclip(&mut r, dst.clipr) {
        return;
    }
    s.draw(r, sp.add(r.min.sub(rmin)), op);
}

/// A GREY1 image: one bit per pixel over `rect`, clipr = rect.
pub struct Bits {
    rect: Rect,
    width: usize,
    words: Vec<u64>,
}

impl Bits {
    /// `allocmemimage(r, GREY1)` + `memfillcolor(DTransparent)`, or None
    /// where Harvey's allocation would fail.
    pub fn new(rect: Rect) -> Option<Bits> {
        if rect.is_empty() {
            return None;
        }
        let w = (i64::from(rect.max.x) - i64::from(rect.min.x)) as usize;
        let h = (i64::from(rect.max.y) - i64::from(rect.min.y)) as usize;
        let n = w.checked_mul(h).filter(|&n| n <= MAX_MASK_PIXELS)?;
        Some(Bits { rect, width: w, words: alloc::vec![0; n.div_ceil(64)] })
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    fn index(&self, x: i32, y: i32) -> usize {
        (y - self.rect.min.y) as usize * self.width + (x - self.rect.min.x) as usize
    }

    pub fn get(&self, x: i32, y: i32) -> bool {
        let i = self.index(x, y);
        self.words[i / 64] >> (i % 64) & 1 != 0
    }

    fn set(&mut self, x: i32, y: i32, v: bool) {
        let i = self.index(x, y);
        if v {
            self.words[i / 64] |= 1 << (i % 64);
        } else {
            self.words[i / 64] &= !(1 << (i % 64));
        }
    }

    fn dst(&self) -> Dst {
        Dst { rect: self.rect, clipr: self.rect }
    }
}

/// Painting memopaque onto GREY1, which has no alpha (da = 1): SinD keeps
/// the source, DinS the destination, every other term is zero.
impl Sink for Bits {
    fn draw(&mut self, r: Rect, _sp: Pt, op: u8) {
        let mut r = r;
        if !rectclip(&mut r, self.rect) {
            return;
        }
        for y in r.min.y..r.max.y {
            for x in r.min.x..r.max.x {
                let v = op & 8 != 0 || (op & 4 != 0 && self.get(x, y));
                self.set(x, y, v);
            }
        }
    }
}

/// `memdraw(dst, r, src, sp, mask, mp, op)` with a GREY1 mask, split into
/// runs (see the module comment).  Source clipping is left to the sink.
fn draw_mask(s: &mut dyn Sink, dst: &Dst, r: Rect, sp: Pt, mask: &Bits, mp: Pt, op: u8) {
    let mut r = r;
    if r.is_empty() {
        return;
    }
    let rmin = r.min;
    if !rectclip(&mut r, dst.rect) || !rectclip(&mut r, dst.clipr) {
        return;
    }
    let d = r.min.sub(rmin);
    let (mut sp, mut mp) = (sp.add(d), mp.add(d));
    let mut mr = Rect { min: mp, max: pt(mp.x + r.dx(), mp.y + r.dy()) };
    let omr = mr;
    if !rectclip(&mut mr, mask.rect) {
        return;
    }
    r.min = r.min.add(mr.min.sub(omr.min));
    r.max = r.max.add(mr.max.sub(omr.max));
    sp = sp.add(mr.min.sub(omr.min));
    mp = mr.min;
    if !s.work(area(r)) {
        return;
    }
    let clear = op & OP_DOUTS == 0;
    for j in 0..r.dy() {
        let my = mp.y + j;
        let mut i = 0;
        while i < r.dx() {
            let v = mask.get(mp.x + i, my);
            let mut e = i + 1;
            while e < r.dx() && mask.get(mp.x + e, my) == v {
                e += 1;
            }
            let run = Rect::new(r.min.x + i, r.min.y + j, r.min.x + e, r.min.y + j + 1);
            let rsp = pt(sp.x + i, sp.y + j);
            if v {
                s.draw(run, rsp, op);
            } else if clear {
                s.draw(run, rsp, OP_CLEAR);
            }
            i = e;
        }
    }
}

// ---------------------------------------------------------------------------
// libdraw icossin.c, icossin2.c
// ---------------------------------------------------------------------------

const SINUS: [i32; 91] = [
    0, 18, 36, 54, 71, 89, 107, 125, 143, 160, 178, 195, 213, 230, 248, 265, 282, 299, 316, 333,
    350, 367, 384, 400, 416, 433, 449, 465, 481, 496, 512, 527, 543, 558, 573, 587, 602, 616, 630,
    644, 658, 672, 685, 698, 711, 724, 737, 749, 761, 773, 784, 796, 807, 818, 828, 839, 849, 859,
    868, 878, 887, 896, 904, 912, 920, 928, 935, 943, 949, 956, 962, 968, 974, 979, 984, 989, 994,
    998, 1002, 1005, 1008, 1011, 1014, 1016, 1018, 1020, 1022, 1023, 1023, 1024, 1024,
];

/// libdraw `icossin`: (cos, sin) of an integral degree, scaled by 1024.
pub fn icossin(deg: i32) -> (i32, i32) {
    let mut deg = deg % 360;
    if deg < 0 {
        deg += 360;
    }
    let (mut sinsign, mut cossign) = (1, 1);
    match deg / 90 {
        2 => {
            sinsign = -1;
            cossign = -1;
            deg -= 180;
        }
        3 => {
            sinsign = -1;
            cossign = -1;
            deg = 180 - (deg - 180);
            cossign = -cossign;
        }
        1 => {
            deg = 180 - deg;
            cossign = -cossign;
        }
        _ => {}
    }
    (cossign * SINUS[90 - deg as usize], sinsign * SINUS[deg as usize])
}

const SINUS2: [i32; 102] = [
    0, 10, 20, 31, 41, 51, 61, 72, 82, 92, 102, 112, 122, 132, 142, 152, 162, 172, 181, 191, 201,
    210, 220, 230, 239, 248, 258, 267, 276, 285, 294, 303, 312, 321, 330, 338, 347, 355, 364, 372,
    380, 388, 397, 405, 412, 420, 428, 436, 443, 451, 458, 465, 472, 480, 487, 493, 500, 507, 514,
    520, 527, 533, 540, 546, 552, 558, 564, 570, 576, 582, 587, 593, 598, 604, 609, 614, 620, 625,
    630, 635, 640, 645, 649, 654, 659, 663, 668, 672, 676, 681, 685, 689, 693, 697, 701, 705, 709,
    713, 717, 720, 724, 728,
];

const COSINUS2: [i32; 102] = [
    1024, 1024, 1024, 1024, 1023, 1023, 1022, 1022, 1021, 1020, 1019, 1018, 1017, 1015, 1014, 1013,
    1011, 1010, 1008, 1006, 1004, 1002, 1000, 998, 996, 993, 991, 989, 986, 983, 981, 978, 975,
    972, 969, 967, 963, 960, 957, 954, 951, 947, 944, 941, 937, 934, 930, 927, 923, 920, 916, 912,
    909, 905, 901, 897, 893, 890, 886, 882, 878, 874, 870, 866, 862, 859, 855, 851, 847, 843, 839,
    835, 831, 827, 823, 819, 815, 811, 807, 804, 800, 796, 792, 788, 784, 780, 776, 773, 769, 765,
    761, 757, 754, 750, 746, 742, 739, 735, 731, 728, 724, 720,
];

/// libdraw `icossin2`: (cos, sin) of the direction (x, y), scaled by 1024.
pub fn icossin2(x: i32, y: i32) -> (i32, i32) {
    if x == 0 {
        return if y >= 0 { (0, ICOSSCALE) } else { (0, -ICOSSCALE) };
    }
    let (mut x, mut y) = (i64::from(x), i64::from(y));
    let (mut sinsign, mut cossign) = (1, 1);
    if x < 0 {
        cossign = -1;
        x = -x;
    }
    if y < 0 {
        sinsign = -1;
        y = -y;
    }
    let (tan, st, ct) =
        if y > x { (1000 * x / y, &COSINUS2, &SINUS2) } else { (1000 * y / x, &SINUS2, &COSINUS2) };
    let tan10 = (tan / 10) as usize;
    let rem = (tan - tan10 as i64 * 10) as i32;
    let s = st[tan10] + (st[tan10 + 1] - st[tan10]) * rem / 10;
    let c = ct[tan10] + (ct[tan10 + 1] - ct[tan10]) * rem / 10;
    (cossign * c, sinsign * s)
}

// ---------------------------------------------------------------------------
// libc port/qsort.c
// ---------------------------------------------------------------------------

/// Plan 9 `qsort`, so that ties fall exactly where Harvey's do.
fn qsort<T: Copy>(a: &mut [T], cmp: &dyn Fn(&T, &T) -> Ordering) {
    let mut base = 0usize;
    let mut n = a.len();
    while n > 1 {
        let pi = if n > 10 {
            let j = n / 6;
            let (pi, pj, pk) = (base + j, base + 3 * j, base + 5 * j);
            let lt = |x: usize, y: usize| cmp(&a[x], &a[y]) == Ordering::Less;
            if lt(pi, pj) {
                if lt(pi, pk) { if lt(pj, pk) { pj } else { pk } } else { pi }
            } else if lt(pj, pk) {
                if lt(pi, pk) { pi } else { pk }
            } else {
                pj
            }
        } else {
            base + (n >> 1)
        };
        a.swap(base, pi);
        let mut pi = base;
        let pn = base + n;
        let mut pj = pn;
        loop {
            loop {
                pi += 1;
                if !(pi < pn && cmp(&a[pi], &a[base]) == Ordering::Less) {
                    break;
                }
            }
            loop {
                pj -= 1;
                if !(pj > base && cmp(&a[pj], &a[base]) == Ordering::Greater) {
                    break;
                }
            }
            if pj < pi {
                break;
            }
            a.swap(pi, pj);
        }
        a.swap(base, pj);
        let j = pj - base;
        n = n - j - 1;
        if j >= n {
            qsort(&mut a[base..base + j], cmp);
            base += j + 1;
        } else {
            qsort(&mut a[base + j + 1..base + j + 1 + n], cmp);
            n = j;
        }
    }
}

// ---------------------------------------------------------------------------
// fillpoly.c
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Seg {
    p0: (i64, i64),
    p1: (i64, i64),
    num: i64,
    den: i64,
    dz: i64,
    dzrem: i64,
    z: i64,
    zerr: i64,
    d: i64,
}

fn lmod(x: i64, y: i64) -> i64 {
    let z = x % y;
    if (z ^ y) > 0 || z == 0 { z } else { z + y }
}

fn sdiv(x: i64, y: i64) -> i64 {
    if (x ^ y) >= 0 || x == 0 {
        return x / y;
    }
    (x + ((y >> 30) | 1)) / y - 1
}

/// fillpoly.c `smuldivmod`, including its truncating negative quotient.
fn smuldivmod(x: i64, y: i64, z: i64, m: &mut i64) -> i64 {
    if x == 0 || y == 0 {
        *m = 0;
        return 0;
    }
    let vx = x.wrapping_mul(y);
    *m = vx % z;
    if *m < 0 {
        *m += z;
    }
    if (vx < 0) == (z < 0) {
        return vx / z;
    }
    -((-vx) / z)
}

/// `memfillpoly(dst, vert, nvert, w, src, sp, op)`.
pub fn fillpoly(s: &mut dyn Sink, dst: &Dst, vert: &[Pt], w: i32, sp: Pt, op: u8) {
    let v: Vec<(i64, i64)> = vert.iter().map(|p| (i64::from(p.x), i64::from(p.y))).collect();
    fillpolysc(s, dst, &v, i64::from(w), (i64::from(sp.x), i64::from(sp.y)), false, 0, op);
}

/// `_memfillpolysc`: `vert` and `sp` are in 1<<fixshift fixed point.
#[allow(clippy::too_many_arguments)]
fn fillpolysc(
    s: &mut dyn Sink,
    dst: &Dst,
    vert: &[(i64, i64)],
    w: i64,
    sp: (i64, i64),
    detail: bool,
    fixshift: u32,
    op: u8,
) {
    let Some(&last) = vert.last() else { return };
    if !s.work(vert.len() as u64) {
        return;
    }
    let sp = ((sp.0 - vert[0].0) >> fixshift, (sp.1 - vert[0].1) >> fixshift);
    let scale = |p: (i64, i64)| if fixshift == 0 { (p.0 << 1, p.1 << 1) } else { p };
    let mut p0 = scale(last);
    let mut segtab: Vec<Seg> = Vec::with_capacity(vert.len());
    for &p in vert {
        let p1 = scale(p);
        segtab.push(Seg { p0, p1, d: 1, ..Seg::default() });
        p0 = p1;
    }
    let fixshift = fixshift.max(1);
    let sp = pt(sp.0 as i32, sp.1 as i32);
    xscan(s, dst, &mut segtab, w, sp, detail, fixshift, op);
    if detail {
        yscan(s, dst, &mut segtab, w, sp, fixshift, op);
    }
}

/// `zsort`: bubble sort below 20 segments, else Plan 9 qsort if unsorted.
fn zsort(seg: &mut [usize], tab: &[Seg]) {
    let n = seg.len();
    if n < 20 {
        let mut q = n;
        loop {
            let mut done = true;
            q -= 1;
            for p in 0..q {
                if tab[seg[p]].z > tab[seg[p + 1]].z {
                    seg.swap(p, p + 1);
                    done = false;
                }
            }
            if done {
                break;
            }
        }
    } else if (0..n - 1).any(|p| tab[seg[p]].z > tab[seg[p + 1]].z) {
        qsort(seg, &|a: &usize, b: &usize| tab[*a].z.cmp(&tab[*b].z));
    }
}

const SENTINEL: usize = usize::MAX;

/// fillpoly.c `xscan`; "fill to infinity" ends the pass, as in Harvey.
#[allow(clippy::too_many_arguments)]
fn xscan(
    s: &mut dyn Sink,
    dst: &Dst,
    tab: &mut [Seg],
    wind: i64,
    sp: Pt,
    detail: bool,
    fixshift: u32,
    op: u8,
) {
    let mut seg: Vec<usize> = Vec::with_capacity(tab.len() + 1);
    for (i, t) in tab.iter_mut().enumerate() {
        if t.p0.1 == t.p1.1 {
            continue;
        }
        if t.p0.1 > t.p1.1 {
            core::mem::swap(&mut t.p0, &mut t.p1);
            t.d = -t.d;
        }
        t.num = t.p1.0 - t.p0.0;
        t.den = t.p1.1 - t.p0.1;
        t.dz = sdiv(t.num, t.den) << fixshift;
        t.dzrem = lmod(t.num, t.den) << fixshift;
        t.dz += sdiv(t.dzrem, t.den);
        t.dzrem = lmod(t.dzrem, t.den);
        seg.push(i);
    }
    if seg.is_empty() {
        return;
    }
    qsort(&mut seg, &|a: &usize, b: &usize| tab[*a].p0.1.cmp(&tab[*b].p0.1));
    seg.push(SENTINEL);

    let onehalf: i64 = 1 << (fixshift - 1);
    let minx = i64::from(dst.clipr.min.x);
    let maxx = i64::from(dst.clipr.max.x);
    let mut y = tab[seg[0]].p0.1;
    if y < i64::from(dst.clipr.min.y) << fixshift {
        y = i64::from(dst.clipr.min.y) << fixshift;
    }
    let mut iy = (y + onehalf) >> fixshift;
    y = (iy << fixshift) + onehalf;
    let maxy = i64::from(dst.clipr.max.y) << fixshift;
    let (mut ep, mut next) = (0usize, 0usize);

    while y < maxy {
        if !s.work(ep as u64 + 1) {
            return;
        }
        let mut q = 0;
        for p in 0..ep {
            let i = seg[p];
            let t = &mut tab[i];
            if t.p1.1 < y {
                continue;
            }
            t.z += t.dz;
            t.zerr += t.dzrem;
            if t.zerr >= t.den {
                t.z += 1;
                t.zerr -= t.den;
            }
            seg[q] = i;
            q += 1;
        }
        let mut p = next;
        while seg[p] != SENTINEL {
            let i = seg[p];
            let t = &mut tab[i];
            if t.p0.1 >= y {
                break;
            }
            if t.p1.1 < y {
                p += 1;
                continue;
            }
            let mut zerr = 0;
            t.z = t.p0.0 + smuldivmod(y - t.p0.1, t.num, t.den, &mut zerr);
            t.zerr = zerr;
            seg[q] = i;
            q += 1;
            p += 1;
        }
        ep = q;
        next = p;
        if ep == 0 {
            if seg[next] == SENTINEL {
                break;
            }
            iy = (tab[seg[next]].p0.1 + onehalf) >> fixshift;
            y = (iy << fixshift) + onehalf;
            continue;
        }
        zsort(&mut seg[..ep], tab);
        let mut p = 0;
        while p < ep {
            let mut cnt = 0;
            let mut x = tab[seg[p]].z;
            let xerr = tab[seg[p]].zerr;
            let xden = tab[seg[p]].den;
            let mut ix = (x + onehalf) >> fixshift;
            if ix >= maxx {
                break;
            }
            if ix < minx {
                ix = minx;
            }
            cnt += tab[seg[p]].d;
            p += 1;
            loop {
                if p == ep {
                    return;
                }
                cnt += tab[seg[p]].d;
                if cnt & wind == 0 {
                    break;
                }
                p += 1;
            }
            let t = tab[seg[p]];
            let x2 = t.z;
            let mut ix2 = (x2 + onehalf) >> fixshift;
            if ix2 <= minx {
                p += 1;
                continue;
            }
            if ix2 > maxx {
                ix2 = maxx;
            }
            if ix == ix2 && detail {
                if xerr * t.den + t.zerr * xden > t.den * xden {
                    x += 1;
                }
                ix = (x + x2) >> (fixshift + 1);
                ix2 = ix + 1;
            }
            fillline(s, dst, ix as i32, ix2 as i32, iy as i32, sp, op);
            p += 1;
        }
        y += 1 << fixshift;
        iy += 1;
    }
}

/// fillpoly.c `yscan`, the vertical pass for thin arrowheads.
fn yscan(s: &mut dyn Sink, dst: &Dst, tab: &mut [Seg], wind: i64, sp: Pt, fixshift: u32, op: u8) {
    let mut seg: Vec<usize> = Vec::with_capacity(tab.len() + 1);
    for (i, t) in tab.iter_mut().enumerate() {
        if t.p0.0 == t.p1.0 {
            continue;
        }
        if t.p0.0 > t.p1.0 {
            core::mem::swap(&mut t.p0, &mut t.p1);
            t.d = -t.d;
        }
        t.num = t.p1.1 - t.p0.1;
        t.den = t.p1.0 - t.p0.0;
        t.dz = sdiv(t.num, t.den) << fixshift;
        t.dzrem = lmod(t.num, t.den) << fixshift;
        t.dz += sdiv(t.dzrem, t.den);
        t.dzrem = lmod(t.dzrem, t.den);
        seg.push(i);
    }
    if seg.is_empty() {
        return;
    }
    qsort(&mut seg, &|a: &usize, b: &usize| tab[*a].p0.0.cmp(&tab[*b].p0.0));
    seg.push(SENTINEL);

    let onehalf: i64 = 1 << (fixshift - 1);
    let miny = i64::from(dst.clipr.min.y);
    let maxy = i64::from(dst.clipr.max.y);
    let mut x = tab[seg[0]].p0.0;
    if x < i64::from(dst.clipr.min.x) << fixshift {
        x = i64::from(dst.clipr.min.x) << fixshift;
    }
    let mut ix = (x + onehalf) >> fixshift;
    x = (ix << fixshift) + onehalf;
    let maxx = i64::from(dst.clipr.max.x) << fixshift;
    let (mut ep, mut next) = (0usize, 0usize);

    while x < maxx {
        if !s.work(ep as u64 + 1) {
            return;
        }
        let mut q = 0;
        for p in 0..ep {
            let i = seg[p];
            let t = &mut tab[i];
            if t.p1.0 < x {
                continue;
            }
            t.z += t.dz;
            t.zerr += t.dzrem;
            if t.zerr >= t.den {
                t.z += 1;
                t.zerr -= t.den;
            }
            seg[q] = i;
            q += 1;
        }
        let mut p = next;
        while seg[p] != SENTINEL {
            let i = seg[p];
            let t = &mut tab[i];
            if t.p0.0 >= x {
                break;
            }
            if t.p1.0 < x {
                p += 1;
                continue;
            }
            let mut zerr = 0;
            t.z = t.p0.1 + smuldivmod(x - t.p0.0, t.num, t.den, &mut zerr);
            t.zerr = zerr;
            seg[q] = i;
            q += 1;
            p += 1;
        }
        ep = q;
        next = p;
        if ep == 0 {
            if seg[next] == SENTINEL {
                break;
            }
            ix = (tab[seg[next]].p0.0 + onehalf) >> fixshift;
            x = (ix << fixshift) + onehalf;
            continue;
        }
        zsort(&mut seg[..ep], tab);
        let mut p = 0;
        while p < ep {
            let mut cnt = 0;
            let mut y = tab[seg[p]].z;
            let yerr = tab[seg[p]].zerr;
            let yden = tab[seg[p]].den;
            let mut iy = (y + onehalf) >> fixshift;
            if iy >= maxy {
                break;
            }
            if iy < miny {
                iy = miny;
            }
            cnt += tab[seg[p]].d;
            p += 1;
            loop {
                if p == ep {
                    return;
                }
                cnt += tab[seg[p]].d;
                if cnt & wind == 0 {
                    break;
                }
                p += 1;
            }
            let t = tab[seg[p]];
            let y2 = t.z;
            let mut iy2 = (y2 + onehalf) >> fixshift;
            if iy2 <= miny {
                p += 1;
                continue;
            }
            if iy2 > maxy {
                iy2 = maxy;
            }
            if iy == iy2 {
                if yerr * t.den + t.zerr * yden > t.den * yden {
                    y += 1;
                }
                iy = (y + y2) >> (fixshift + 1);
                fillline(s, dst, ix as i32, ix as i32 + 1, iy as i32, sp, op);
            }
            p += 1;
        }
        x += 1 << fixshift;
        ix += 1;
    }
}

/// fillpoly.c `fillline`/`fillpoint`: one span, src offset by `sp`.
fn fillline(s: &mut dyn Sink, dst: &Dst, left: i32, right: i32, y: i32, sp: Pt, op: u8) {
    let r = Rect::new(left, y, right, y + 1);
    draw(s, dst, r, sp.add(pt(left, y)), op);
}

// ---------------------------------------------------------------------------
// line.c, poly.c
// ---------------------------------------------------------------------------

/// line.c `membrush`: a filled disc of `radius` in a GREY1 square.
fn membrush(radius: i32, s: &mut dyn Sink) -> Option<Bits> {
    let side = radius.checked_mul(2)?.checked_add(1)?;
    let mut b = Bits::new(Rect::new(0, 0, side, side))?;
    if !s.work(b.words.len() as u64) {
        return None;
    }
    let dst = b.dst();
    let c = pt(radius, radius);
    ellipse(&mut Charged { bits: &mut b, outer: s }, &dst, c, radius, radius, -1, c, OP_S);
    Some(b)
}

fn discend(s: &mut dyn Sink, dst: &Dst, p: Pt, radius: i32, dsrc: Pt, op: u8) {
    if let Some(disc) = membrush(radius, s) {
        let r = Rect::new(p.x - radius, p.y - radius, p.x + radius + 1, p.y + radius + 1);
        draw_mask(s, dst, r, r.min.add(dsrc), &disc, pt(0, 0), op);
    }
}

/// line.c `arrowend`: five fixed-point points of an arrowhead at `tip`.
fn arrowend(tip: (i64, i64), end: i32, sin: i64, cos: i64, radius: i64) -> [(i64, i64); 5] {
    let (x1, x2, x3) = if end == END_ARROW {
        (ARROW1, ARROW2, ARROW3)
    } else {
        let e = i64::from(end);
        ((e >> 5) & 0x1FF, (e >> 14) & 0x1FF, (e >> 23) & 0x1FF)
    };
    let (tx, ty) = tip;
    [
        (
            tx + ((2 * radius + 1) * sin / 2 - x1 * cos),
            ty - ((2 * radius + 1) * cos / 2 + x1 * sin),
        ),
        (
            tx + ((2 * radius + 2 * x3 + 1) * sin / 2 - x2 * cos),
            ty - ((2 * radius + 2 * x3 + 1) * cos / 2 + x2 * sin),
        ),
        (tx, ty),
        (
            tx + (-(2 * radius + 2 * x3 + 1) * sin / 2 - x2 * cos),
            ty - (-(2 * radius + 2 * x3 + 1) * cos / 2 + x2 * sin),
        ),
        (
            tx + (-(2 * radius + 1) * sin / 2 - x1 * cos),
            ty + ((2 * radius + 1) * cos / 2 - x1 * sin),
        ),
    ]
}

/// `memimageline(dst, p0, p1, end0, end1, radius, src, sp, op)`.
#[allow(clippy::too_many_arguments)]
pub fn line(
    s: &mut dyn Sink,
    dst: &Dst,
    p0: Pt,
    p1: Pt,
    end0: i32,
    end1: i32,
    radius: i32,
    src: &Src,
    sp: Pt,
    op: u8,
) {
    let (mut p0, mut p1, mut end0, mut end1) = (p0, p1, end0, end1);
    if radius < 0 {
        return;
    }
    let mut clipr = dst.clipr;
    if !rectclip(&mut clipr, dst.rect) || !rectclip(&mut clipr, dst.clipr) {
        return;
    }
    let d = sp.sub(p0);
    if !rectclip(&mut clipr, src.clipr.sub(d)) {
        return;
    }
    if !src.repl && !rectclip(&mut clipr, src.rect.sub(d)) {
        return;
    }
    let hor = (i64::from(p1.x) - i64::from(p0.x)).abs() > (i64::from(p1.y) - i64::from(p0.y)).abs();
    if (hor && p0.x > p1.x) || (!hor && p0.y > p1.y) {
        core::mem::swap(&mut p0, &mut p1);
        core::mem::swap(&mut end0, &mut end1);
    }
    let cdst = Dst { rect: dst.rect, clipr };

    if (p0.x == p1.x || p0.y == p1.y)
        && end0 & END_MASK == END_SQUARE
        && end1 & END_MASK == END_SQUARE
    {
        let mut r = Rect { min: p0, max: p1 };
        if p0.x == p1.x {
            r.min.x -= radius;
            r.max.x += radius + 1;
        } else {
            r.min.y -= radius;
            r.max.y += radius + 1;
        }
        draw(s, &cdst, r, r.min.add(d), op);
        return;
    }

    let (cos, sin) = icossin2(p1.x - p0.x, p1.y - p0.y);
    let (cos, sin, radius64) = (i64::from(cos), i64::from(sin), i64::from(radius));
    let dx = (sin * (2 * radius64 + 1)) / 2;
    let dy = (cos * (2 * radius64 + 1)) / 2;
    let scale = i64::from(ICOSSCALE);
    let dfix = (i64::from(d.x) * scale, i64::from(d.y) * scale);
    let mut pts: Vec<(i64, i64)> = Vec::with_capacity(10);

    let q = (
        scale * i64::from(p0.x) + scale / 2 - cos / 2,
        scale * i64::from(p0.y) + scale / 2 - sin / 2,
    );
    match end0 & END_MASK {
        END_ARROW => {
            let a = arrowend(q, end0, -sin, -cos, radius64);
            fillpolysc(s, &cdst, &a, !0, (a[0].0 + dfix.0, a[0].1 + dfix.1), true, 10, op);
            pts.push(a[0]);
            pts.push(a[4]);
        }
        e => {
            if e == END_DISC {
                discend(s, &cdst, p0, radius, d, op);
            }
            pts.push((q.0 - dx, q.1 + dy));
            pts.push((q.0 + dx, q.1 - dy));
        }
    }
    let q = (
        scale * i64::from(p1.x) + scale / 2 + cos / 2,
        scale * i64::from(p1.y) + scale / 2 + sin / 2,
    );
    match end1 & END_MASK {
        END_ARROW => {
            let a = arrowend(q, end1, sin, cos, radius64);
            fillpolysc(s, &cdst, &a, !0, (a[0].0 + dfix.0, a[0].1 + dfix.1), true, 10, op);
            pts.push(a[0]);
            pts.push(a[4]);
        }
        e => {
            if e == END_DISC {
                discend(s, &cdst, p1, radius, d, op);
            }
            pts.push((q.0 + dx, q.1 - dy));
            pts.push((q.0 - dx, q.1 + dy));
        }
    }
    let sp0 = (pts[0].0 + dfix.0, pts[0].1 + dfix.1);
    fillpolysc(s, &cdst, &pts, !0, sp0, false, 10, op);
}

/// `mempoly`: joined segments, inner joints with disc ends.
#[allow(clippy::too_many_arguments)]
pub fn poly(
    s: &mut dyn Sink,
    dst: &Dst,
    vert: &[Pt],
    end0: i32,
    end1: i32,
    radius: i32,
    src: &Src,
    sp: Pt,
    op: u8,
) {
    if vert.len() < 2 {
        return;
    }
    let d = sp.sub(vert[0]);
    for i in 1..vert.len() {
        if !s.work(1) {
            return;
        }
        let e0 = if i == 1 { end0 } else { END_DISC };
        let e1 = if i == vert.len() - 1 { end1 } else { END_DISC };
        line(s, dst, vert[i - 1], vert[i], e0, e1, radius, src, d.add(vert[i - 1]), op);
    }
}

/// line.c `memlineendsize`.
pub fn lineendsize(end: i32) -> i32 {
    if end & 0x3F != END_ARROW {
        return 0;
    }
    if end == END_ARROW { ARROW3 as i32 } else { (end >> 23) & 0x1FF }
}

/// line.c `memlinebbox`.
pub fn linebbox(p0: Pt, p1: Pt, end0: i32, end1: i32, radius: i32) -> Rect {
    let extra = lineendsize(end0).max(lineendsize(end1));
    let e = radius.saturating_add(extra);
    let r1 = Rect::new(
        p0.x.min(p1.x).saturating_sub(e),
        p0.y.min(p1.y).saturating_sub(e),
        p0.x.max(p1.x).saturating_add(e),
        p0.y.max(p1.y).saturating_add(e),
    );
    let mut r = Rect::new(10_000_000, 10_000_000, -10_000_000, -10_000_000);
    for p in [r1.min, r1.max] {
        r.min.x = r.min.x.min(p.x);
        r.min.y = r.min.y.min(p.y);
        r.max.x = r.max.x.max(p.x.saturating_add(1));
        r.max.y = r.max.y.max(p.y.saturating_add(1));
    }
    r
}

// ---------------------------------------------------------------------------
// ellipse.c
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct State {
    a: i64,
    x: i64,
    a2: i64,
    b2: i64,
    b2x: i64,
    a2y: i64,
    c1: i64,
    c2: i64,
    ee: i64,
    dxe: i64,
    dye: i64,
    d2xe: i64,
    d2ye: i64,
}

fn newstate(a: i64, b: i64) -> State {
    let a2 = a * a;
    let b2 = b * b;
    let a2y = a2 * b;
    let ee = -a2y;
    State {
        a,
        x: 0,
        a2,
        b2,
        b2x: 0,
        a2y,
        c1: -((a2 >> 2) + (a & 1) + b2),
        c2: -((b2 >> 2) + (b & 1)),
        ee,
        dxe: 0,
        dye: ee << 1,
        d2xe: b2 << 1,
        d2ye: a2 << 1,
    }
}

/// ellipse.c `step`: the x of the rightmost pixel on the next scan line.
fn step(s: &mut State) -> i64 {
    while s.x < s.a {
        if s.ee + s.b2x <= s.c1 || s.ee + s.a2y <= s.c2 {
            s.dxe += s.d2xe;
            s.ee += s.dxe;
            s.b2x += s.b2;
            s.x += 1;
            continue;
        }
        s.dye += s.d2ye;
        s.ee += s.dye;
        s.a2y -= s.a2;
        if s.ee - s.a2y <= s.c2 {
            s.dxe += s.d2xe;
            s.ee += s.dxe;
            s.b2x += s.b2;
            let x = s.x;
            s.x += 1;
            return x;
        }
        break;
    }
    s.x
}

struct Param<'a> {
    dst: Dst,
    c: Pt,
    t: i32,
    sp: Pt,
    disc: Option<&'a Bits>,
    op: u8,
}

/// `memellipse(dst, c, a, b, t, src, sp, op)`; `t < 0` fills.
#[allow(clippy::too_many_arguments)]
pub fn ellipse(s: &mut dyn Sink, dst: &Dst, c: Pt, a: i32, b: i32, t: i32, sp: Pt, op: u8) {
    let a = a.wrapping_abs();
    let b = b.wrapping_abs();
    let p = Param { dst: *dst, c, t, sp: sp.sub(c), disc: None, op };
    let (a64, b64, t64) = (i64::from(a), i64::from(b), i64::from(t));
    let u = (t64 << 1) * (a64 - b64);
    if (b < a && u > b64 * b64) || (a < b && -u > a64 * a64) {
        let mut st = newstate(a64, b64);
        bellipse(s, b64, &mut st, &p);
        return;
    }
    let (inb, mut out, mut y) = if t < 0 {
        (-1, newstate(a64, b64), b64)
    } else {
        (b64 - t64, newstate(a64 + t64, b64 + t64), b64 + t64)
    };
    let mut inn = if t > 0 { newstate(a64 - t64, inb) } else { State::default() };
    let mut inx: i64 = 0;
    // step() walks x from 0 to a+t across the whole loop.
    if !s.work((a64 + t64.max(0)) as u64) {
        return;
    }
    while y >= 0 {
        if !s.work(1) {
            return;
        }
        let outx = step(&mut out);
        if y > inb {
            erect(s, -outx, y, outx, y, &p);
            if y != 0 {
                erect(s, -outx, -y, outx, -y, &p);
            }
            y -= 1;
            continue;
        }
        if t > 0 {
            inx = step(&mut inn);
            if y == inb {
                inx = 0;
            }
        } else if inx > outx {
            inx = outx;
        }
        erect(s, inx, y, outx, y, &p);
        if y != 0 {
            erect(s, inx, -y, outx, -y, &p);
        }
        erect(s, -outx, y, -inx, y, &p);
        if y != 0 {
            erect(s, -outx, -y, -inx, -y, &p);
        }
        inx = outx + 1;
        y -= 1;
    }
}

/// ellipse.c `bellipse`: a very thick ellipse brushed with a disc.
fn bellipse(s: &mut dyn Sink, y: i64, st: &mut State, p: &Param<'_>) {
    let t = p.t;
    let Some(mut disc) = Bits::new(Rect::new(-t, -t, t + 1, t + 1)) else { return };
    if !s.work(disc.words.len() as u64) {
        return;
    }
    let ddst = disc.dst();
    ellipse(&mut Charged { bits: &mut disc, outer: s }, &ddst, pt(0, 0), t, t, -1, pt(0, 0), p.op);
    let p = Param { dst: p.dst, c: p.c, t, sp: p.sp, disc: Some(&disc), op: p.op };
    let mut y = y;
    let mut oy = y;
    let mut ox = 0;
    let mut x = step(st);
    let mut nx = x;
    loop {
        if !s.work(1) {
            return;
        }
        while nx == x {
            let old = y;
            y -= 1;
            if old <= 0 {
                break;
            }
            nx = step(st);
        }
        y += 1;
        eline(s, -x, -oy, -ox, -y, &p);
        eline(s, ox, -oy, x, -y, &p);
        eline(s, -x, y, -ox, oy, &p);
        eline(s, ox, y, x, oy, &p);
        ox = x + 1;
        x = nx;
        y -= 1;
        oy = y;
        if oy <= 0 {
            break;
        }
    }
}

/// ellipse.c `erect`: closed coordinates relative to the centre.
fn erect(s: &mut dyn Sink, x0: i64, y0: i64, x1: i64, y1: i64, p: &Param<'_>) {
    let c = (i64::from(p.c.x), i64::from(p.c.y));
    let r = Rect::new(
        (c.0 + x0) as i32,
        (c.1 + y0) as i32,
        (c.0 + x1 + 1) as i32,
        (c.1 + y1 + 1) as i32,
    );
    draw(s, &p.dst, r, p.sp.add(r.min), p.op);
}

/// ellipse.c `epoint`: one disc-brushed point.
fn epoint(s: &mut dyn Sink, x: i64, y: i64, p: &Param<'_>) {
    let Some(disc) = p.disc else { return };
    let p0 = pt((i64::from(p.c.x) + x) as i32, (i64::from(p.c.y) + y) as i32);
    let r = disc.rect().add(p0);
    draw_mask(s, &p.dst, r, p.sp.add(r.min), disc, disc.rect().min, p.op);
}

/// ellipse.c `eline`: a brushed horizontal or vertical line.
fn eline(s: &mut dyn Sink, x0: i64, y0: i64, x1: i64, y1: i64, p: &Param<'_>) {
    let t = i64::from(p.t);
    if x1 > x0 + 1 {
        erect(s, x0 + 1, y0 - t, x1 - 1, y1 + t, p);
    } else if y1 > y0 + 1 {
        erect(s, x0 - t, y0 + 1, x1 + t, y1 - 1, p);
    }
    epoint(s, x0, y0, p);
    if x1 - x0 != 0 || y1 - y0 != 0 {
        epoint(s, x1, y1, p);
    }
}

// ---------------------------------------------------------------------------
// arc.c
// ---------------------------------------------------------------------------

const CORNERS: [(i32, i32); 4] = [(1, 1), (-1, 1), (-1, -1), (1, -1)];

/// `memarc(dst, c, a, b, t, src, sp, alpha, phi, op)`.
#[allow(clippy::too_many_arguments)]
pub fn arc(
    s: &mut dyn Sink,
    dst: &Dst,
    c: Pt,
    a: i32,
    b: i32,
    t: i32,
    sp: Pt,
    alpha: i32,
    phi: i32,
    op: u8,
) {
    let a = a.wrapping_abs();
    let b = b.wrapping_abs();
    let w = t.max(0);
    let mut alpha = -i64::from(alpha);
    let mut phi = -i64::from(phi);
    let mut beta = alpha + phi;
    if phi < 0 {
        core::mem::swap(&mut alpha, &mut beta);
        phi = -phi;
    }
    if phi >= 360 {
        ellipse(s, dst, c, a, b, t, sp, op);
        return;
    }
    if alpha < 0 {
        alpha = alpha.rem_euclid(360);
    }
    if beta < 0 {
        beta = beta.rem_euclid(360);
    }
    let mut c1 = ((alpha / 90) & 3) as usize;
    let c2 = ((beta / 90) & 3) as usize;
    let rect = Rect::new(-a - w, -b - w, a + w + 1, b + w + 1);
    let m = rect.max.x.max(rect.max.y);
    let m1 = (m + ICOSSCALE - 1) >> 10;
    let m = m1 << 10;
    let mut bnd: Vec<Pt> = Vec::with_capacity(8);
    bnd.push(pt(0, 0));
    let (cx, sy) = icossin((alpha % 360) as i32);
    bnd.push(pt(cx * m1, sy * m1));
    loop {
        bnd.push(pt(CORNERS[c1].0 * m, CORNERS[c1].1 * m));
        if c1 == c2 && phi < 180 {
            break;
        }
        c1 = (c1 + 1) & 3;
        phi -= 90;
    }
    let (cx, sy) = icossin((beta % 360) as i32);
    bnd.push(pt(cx * m1, sy * m1));

    let Some(mut wedge) = Bits::new(rect) else { return };
    if !s.work(3 * wedge.words.len() as u64) {
        return;
    }
    let wdst = wedge.dst();
    fillpoly(&mut Charged { bits: &mut wedge, outer: s }, &wdst, &bnd, !0, pt(0, 0), OP_S);
    let Some(mut figure) = Bits::new(rect) else { return };
    let fdst = figure.dst();
    ellipse(&mut Charged { bits: &mut figure, outer: s }, &fdst, pt(0, 0), a, b, t, pt(0, 0), OP_S);
    // memimagedraw(mask, rect, figure, rect.min, wedge, rect.min, S): figure
    // where the wedge is set, zero elsewhere.
    for i in 0..figure.words.len() {
        figure.words[i] &= wedge.words[i];
    }
    let mask = figure;
    let full = Rect { min: dst.rect.min, max: dst.rect.max };
    let off = c.sub(dst.rect.min);
    draw_mask(s, dst, full, sp.sub(off), &mask, pt(0, 0).sub(off), op);
}

#[cfg(test)]
mod tests;
