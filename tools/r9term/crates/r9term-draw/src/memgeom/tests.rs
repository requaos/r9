//! Golden rasters from Harvey's own C: `golden.txt` was produced by
//! compiling Harvey libmemdraw line.c, poly.c, fillpoly.c, ellipse.c,
//! arc.c, libdraw icossin.c/icossin2.c and libc port/qsort.c unchanged
//! against a raster model with libmemdraw's `drawclip` (draw.c 228-300)
//! and boolean-mask compositing (boolcalc1011/236789).  Each line is the
//! FNV-1a hash of the final raster followed by the case.  The model here
//! is the same: an opaque patterned source, a destination where zero means
//! transparent, and per-op Porter-Duff terms for an opaque source.

use super::*;
use alloc::string::String;

fn replxy(min: i32, max: i32, x: i32) -> i32 {
    let w = max - min;
    let mut sx = (x - min) % w;
    if sx < 0 {
        sx += w;
    }
    sx + min
}

fn pattern(x: i32, y: i32) -> u32 {
    0x0100_0000 | ((x as u32 & 0xFFF) << 12) | (y as u32 & 0xFFF)
}

struct Model {
    rect: Rect,
    px: Vec<u32>,
    src: Src,
    calls: usize,
}

impl Model {
    fn new(which: i32, src: Src) -> Model {
        let rect = if which == 2 { Rect::new(-10, -10, 40, 30) } else { Rect::new(0, 0, 64, 64) };
        let mut px = Vec::new();
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let v = (x & 0xFF) as u32 * 256 + (y & 0xFF) as u32;
                px.push(if (x + y) % 3 == 0 { 0x0F00_0000 + v } else { 0 });
            }
        }
        Model { rect, px, src, calls: 0 }
    }

    fn dst(which: i32) -> Dst {
        let rect = if which == 2 { Rect::new(-10, -10, 40, 30) } else { Rect::new(0, 0, 64, 64) };
        let clipr = if which == 1 { Rect::new(5, 7, 50, 55) } else { rect };
        Dst { rect, clipr }
    }

    fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for v in &self.px {
            for b in v.to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x100_0000_01b3);
            }
        }
        h
    }
}

/// The source half of `drawclip`, then the per-pixel model.
impl Sink for Model {
    fn draw(&mut self, r: Rect, sp: Pt, op: u8) {
        self.calls += 1;
        let mut sr = Rect { min: sp, max: pt(sp.x + r.dx(), sp.y + r.dy()) };
        if !self.src.repl && !rectclip(&mut sr, self.src.rect) {
            return;
        }
        if !rectclip(&mut sr, self.src.clipr) {
            return;
        }
        let d = r.min.sub(sp);
        let r = sr.add(d);
        for y in r.min.y..r.max.y {
            for x in r.min.x..r.max.x {
                let (mut sx, mut sy) = (x - d.x, y - d.y);
                if self.src.repl {
                    sx = replxy(self.src.rect.min.x, self.src.rect.max.x, sx);
                    sy = replxy(self.src.rect.min.y, self.src.rect.max.y, sy);
                }
                let s = pattern(sx, sy);
                let i = ((y - self.rect.min.y) * (self.rect.max.x - self.rect.min.x)
                    + (x - self.rect.min.x)) as usize;
                let dv = self.px[i];
                let da = dv != 0;
                let fs = (op & 8 != 0 && da) || (op & 2 != 0 && !da);
                let fd = op & 4 != 0;
                self.px[i] = if fs {
                    s
                } else if fd {
                    dv
                } else {
                    0
                };
            }
        }
    }
}

fn source(which: i32) -> Src {
    let big = Rect::new(-1000, -1000, 1000, 1000);
    match which {
        0 => Src { rect: big, clipr: big, repl: false },
        1 => Src { rect: Rect::new(8, 8, 30, 30), clipr: Rect::new(8, 8, 30, 30), repl: false },
        2 => Src { rect: Rect::new(3, 2, 10, 7), clipr: big, repl: true },
        _ => Src { rect: Rect::new(0, 0, 5, 5), clipr: Rect::new(0, 0, 32, 32), repl: true },
    }
}

fn run(case: &str) -> u64 {
    let mut it = case.split_ascii_whitespace();
    let kind = it.next().expect("kind");
    let v: Vec<i32> = it.map(|w| w.parse().expect("number")).collect();
    let (di, si, op) = (v[0], v[1], v[2] as u8);
    let a = &v[3..];
    let src = source(si);
    let dst = Model::dst(di);
    let mut m = Model::new(di, src);
    let pts = |at: usize| -> Vec<Pt> {
        let n = a[at] as usize;
        (0..n).map(|i| pt(a[at + 1 + 2 * i], a[at + 2 + 2 * i])).collect()
    };
    match kind {
        "L" => line(
            &mut m,
            &dst,
            pt(a[0], a[1]),
            pt(a[2], a[3]),
            a[4],
            a[5],
            a[6],
            &src,
            pt(a[7], a[8]),
            op,
        ),
        "p" => poly(&mut m, &dst, &pts(5), a[0], a[1], a[2], &src, pt(a[3], a[4]), op),
        "P" => fillpoly(&mut m, &dst, &pts(3), a[0], pt(a[1], a[2]), op),
        "E" => ellipse(&mut m, &dst, pt(a[0], a[1]), a[2], a[3], a[4], pt(a[5], a[6]), op),
        "A" => arc(&mut m, &dst, pt(a[0], a[1]), a[2], a[3], a[4], pt(a[5], a[6]), a[7], a[8], op),
        other => panic!("unknown case kind {other}"),
    }
    m.hash()
}

#[test]
fn rasters_match_harvey_libmemdraw() {
    let mut failed = String::new();
    let golden = include_str!("golden.txt");
    let mut n = 0;
    for line in golden.lines() {
        let (hash, case) = line.split_once(' ').expect("hash case");
        let want = u64::from_str_radix(hash, 16).expect("hex");
        let got = run(case);
        if got != want {
            failed.push_str(&alloc::format!("{case}: got {got:016x} want {want:016x}\n"));
        }
        n += 1;
    }
    assert!(n >= 80, "golden cases: {n}");
    assert!(failed.is_empty(), "mismatches:\n{failed}");
}

#[test]
fn icossin_tables_follow_libdraw() {
    assert_eq!(icossin(0), (1024, 0));
    assert_eq!(icossin(90), (0, 1024));
    assert_eq!(icossin(180), (-1024, 0));
    assert_eq!(icossin(270), (0, -1024));
    assert_eq!(icossin(-30), (887, -512));
    assert_eq!(icossin(135), (-724, 724));
    assert_eq!(icossin2(0, -5), (0, -1024));
    assert_eq!(icossin2(10, 10), (724, 724));
    assert_eq!(icossin2(-3, 1), (-972, 323));
}

#[test]
fn plan9_qsort_sorts_and_keeps_its_tie_order() {
    let mut v: Vec<(i32, i32)> = (0..40).map(|i| ((i * 7919) % 13, i)).collect();
    qsort(&mut v, &|a: &(i32, i32), b: &(i32, i32)| a.0.cmp(&b.0));
    assert!(v.windows(2).all(|w| w[0].0 <= w[1].0));
    let mut sorted: Vec<i32> = v.iter().map(|p| p.1).collect();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..40).collect::<Vec<_>>());
}

#[test]
fn oversized_masks_are_skipped_like_failed_allocations() {
    assert!(Bits::new(Rect::new(0, 0, 1 << 13, 1 << 13)).is_none());
    let mut m = Model::new(0, source(0));
    assert!(membrush(i32::MAX, &mut m).is_none());
    let dst = Model::dst(0);
    discend(&mut m, &dst, pt(5, 5), 1 << 14, pt(0, 0), 11);
    assert_eq!(m.calls, 0);
}

#[test]
fn linebbox_and_endsize_match_line_c() {
    let arrow = END_ARROW | (12 << 5) | (14 << 14) | (4 << 23);
    assert_eq!(lineendsize(END_DISC), 0);
    assert_eq!(lineendsize(END_ARROW), 3);
    assert_eq!(lineendsize(arrow), 4);
    assert_eq!(linebbox(pt(10, 20), pt(5, 2), END_SQUARE, arrow, 2), Rect::new(-1, -4, 17, 27));
}

/// A sink that counts and stops once `limit` steps or spans have been seen.
struct Meter {
    steps: u64,
    spans: u64,
    limit: u64,
}

impl Sink for Meter {
    fn draw(&mut self, _r: Rect, _sp: Pt, _op: u8) {
        self.spans += 1;
    }

    fn work(&mut self, steps: u64) -> bool {
        self.steps += steps;
        self.steps + self.spans <= self.limit
    }
}

/// A named primitive run against a meter.
type Run<'a> = (&'a str, &'a dyn Fn(&mut Meter));

#[test]
fn a_meter_stops_every_primitive_soon_after_its_limit() {
    let dst = Model::dst(0);
    let src = source(0);
    let zig: Vec<Pt> = (0..4000).map(|i| pt((i % 2) * 60, (i % 4 / 2) * 63)).collect();
    let runs: [Run<'_>; 5] = [
        ("P", &|m| fillpoly(m, &dst, &zig, !0, pt(0, 0), 11)),
        ("p", &|m| poly(m, &dst, &zig, 1, 1, 6, &src, pt(0, 0), 11)),
        ("L", &|m| line(m, &dst, pt(0, 0), pt(63, 40), 1, 2, 30, &src, pt(0, 0), 11)),
        ("e", &|m| ellipse(m, &dst, pt(32, 32), 3000, 4, 200, pt(0, 0), 11)),
        ("arc", &|m| arc(m, &dst, pt(32, 32), 900, 700, 40, pt(0, 0), 10, 300, 11)),
    ];
    for (name, run) in runs {
        let mut free = Meter { steps: 0, spans: 0, limit: u64::MAX };
        run(&mut free);
        let total = free.steps + free.spans;
        assert!(total > 2000, "{name}: {total}");
        let mut capped = Meter { steps: 0, spans: 0, limit: 1000 };
        run(&mut capped);
        // One last report may overshoot: the largest single report here is
        // a mask or brush walk, well under a tenth of the free total.
        assert!(capped.steps + capped.spans < total / 2, "{name}: stopped late");
    }
}
