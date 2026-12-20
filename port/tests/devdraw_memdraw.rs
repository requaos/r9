//! Pixel goldens for `#i` `d` against Harvey libmemdraw semantics (H6):
//! drawclip (draw.c:228-316), replicated sampling, premultiplied alpha,
//! the twelve operators (alphacalc*, draw.c:810-1129), the per-draw op
//! reset (devdraw.c drawclientop) and the host-blit copy gate.
//!
//! Expected values are worked by hand from draw.c's `MUL`/`MUL2` macros
//! (draw.c:21, 46) or checked against drawtest.c's `drawonepixel`
//! reference (drawtest.c:970-1018).

use std::cell::RefCell;
use std::rc::Rc;

use port::Result;
use port::dat::{ORDWR, OWRITE};
use port::devdraw::{
    BlitCmd, CHAN_GREY8, CHAN_RGBA32, CHAN_XRGB32, DrawDevice, HostBlit, OP_CLEAR, OP_S, OP_SOVERD,
    Point, Rect,
};

const WHITE: u32 = 0xFFFF_FFFF;
const BIG: Rect = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);

struct Dev {
    dev: DrawDevice,
    id: u32,
    data: port::dat::Chan,
}

impl Dev {
    fn new(w: u32, h: u32) -> Self {
        let mut dev = DrawDevice::with_screen(w, h);
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let mut new = dev.open(&new, ORDWR).expect("open new");
        let mut buf = [0u8; 144];
        let n = dev.read(&mut new, &mut buf, 0).expect("ctl record");
        let text = String::from_utf8_lossy(&buf[..n as usize]);
        let id: u32 = text.split_whitespace().next().unwrap().parse().unwrap();
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        let data = dev.walk(&dir, b"data").expect("data");
        let data = dev.open(&data, OWRITE).expect("open data");
        Self { dev, id, data }
    }

    fn send(&mut self, packet: &[u8]) {
        self.dev.write(&mut self.data, packet, 0).expect("draw message");
    }

    fn alloc(&mut self, id: u32, r: Rect, chan: u32, repl: bool, clipr: Rect, color: u32) {
        let mut p = vec![b'b'];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&[0; 5]);
        p.extend_from_slice(&chan.to_le_bytes());
        p.push(u8::from(repl));
        p.extend_from_slice(&rect_bytes(r));
        p.extend_from_slice(&rect_bytes(clipr));
        p.extend_from_slice(&color.to_le_bytes());
        self.send(&p);
    }

    /// Load `0xRRGGBBAA` words into an r8g8b8a8 image (memory order A,B,G,R).
    fn load_rgba(&mut self, id: u32, r: Rect, px: &[u32]) {
        let mut p = vec![b'y'];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        for v in px {
            p.extend_from_slice(&v.to_le_bytes());
        }
        self.send(&p);
    }

    fn load_bytes(&mut self, id: u32, r: Rect, bytes: &[u8]) {
        let mut p = vec![b'y'];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        p.extend_from_slice(bytes);
        self.send(&p);
    }

    fn clip(&mut self, id: u32, repl: bool, clipr: Rect) {
        let mut p = vec![b'c'];
        p.extend_from_slice(&id.to_le_bytes());
        p.push(u8::from(repl));
        p.extend_from_slice(&rect_bytes(clipr));
        self.send(&p);
    }

    fn op(&mut self, op: u8) {
        self.send(&[b'O', op]);
    }

    fn draw(&mut self, dst: u32, src: u32, mask: u32, r: Rect, p0: (i32, i32), p1: (i32, i32)) {
        let mut p = vec![b'd'];
        for v in [dst, src, mask] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(&rect_bytes(r));
        for v in [p0.0, p0.1, p1.0, p1.1] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(p.len(), 45);
        self.send(&p);
    }

    fn px(&self, img: u32, x: i32, y: i32) -> u32 {
        self.dev.client(self.id).unwrap().pixel(img, x, y).expect("pixel")
    }
}

fn rect_bytes(r: Rect) -> Vec<u8> {
    [r.min.x, r.min.y, r.max.x, r.max.y].iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::from_coords(x0, y0, x1, y1)
}

/// libdraw's opaque mask as r9-draw allocates it: 1×1, replicated, white.
fn opaque_mask(d: &mut Dev, id: u32) {
    d.alloc(id, rect(0, 0, 1, 1), CHAN_GREY8, true, BIG, WHITE);
}

#[test]
fn replicated_source_tiles_the_whole_tile() {
    // A 2×2 tile at (0,0); dst(x,y) takes tile(drawreplxy(p0 + (x - r.min))).
    let mut d = Dev::new(6, 4);
    let tile = [0x1111_11FF, 0x2222_22FF, 0x3333_33FF, 0x4444_44FF];
    d.alloc(1, rect(0, 0, 2, 2), CHAN_RGBA32, true, BIG, 0);
    d.load_rgba(1, rect(0, 0, 2, 2), &tile);
    d.draw(0, 1, 0, rect(1, 1, 6, 4), (0, 0), (0, 0));
    for y in 1..4 {
        for x in 1..6 {
            let want = tile[(((y - 1) % 2) * 2 + (x - 1) % 2) as usize];
            assert_eq!(d.px(0, x, y), want, "({x},{y})");
        }
    }
    assert_eq!(d.px(0, 0, 0), 0x0000_00FF, "outside r untouched");

    // A negative source point wraps from the far edge (drawreplxy, drawrepl.c:6-14).
    d.draw(0, 1, 0, rect(0, 0, 2, 1), (-1, -1), (-1, -1));
    assert_eq!((d.px(0, 0, 0), d.px(0, 1, 0)), (tile[3], tile[2]));
}

#[test]
fn replicated_mask_tiles_and_follows_the_mask_point() {
    // A 2×1 GREY8 mask [0x00, 0xFF] tiled across 4 pixels from mp=(1,0):
    // coverage 0xFF, 0x00, 0xFF, 0x00, so S writes red at x=0 and x=2 only.
    let mut d = Dev::new(4, 1);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0xFF00_00FF);
    d.alloc(2, rect(0, 0, 2, 1), CHAN_GREY8, true, BIG, 0);
    d.load_bytes(2, rect(0, 0, 2, 1), &[0x00, 0xFF]);
    d.op(OP_S);
    d.draw(0, 1, 2, rect(0, 0, 4, 1), (0, 0), (1, 0));
    let row: Vec<u32> = (0..4).map(|x| d.px(0, x, 0)).collect();
    // alphacalc2810 with op S: fs = ma, so a zero mask writes all-zero.
    assert_eq!(row, [0xFF00_00FF, 0, 0xFF00_00FF, 0]);
}

#[test]
fn source_clipr_clips_the_draw() {
    let mut d = Dev::new(4, 4);
    d.alloc(1, rect(0, 0, 4, 4), CHAN_RGBA32, false, rect(0, 0, 4, 4), 0xFF00_00FF);
    d.clip(1, false, rect(1, 1, 3, 3));
    d.draw(0, 1, 0, rect(0, 0, 4, 4), (0, 0), (0, 0));
    for y in 0..4 {
        for x in 0..4 {
            let inside = (1..3).contains(&x) && (1..3).contains(&y);
            let want = if inside { 0xFF00_00FF } else { 0x0000_00FF };
            assert_eq!(d.px(0, x, y), want, "({x},{y})");
        }
    }

    // A replicated source tiles only inside its clipr (draw.c:254).
    let mut d = Dev::new(4, 4);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, rect(0, 0, 2, 2), 0x00FF_00FF);
    d.draw(0, 1, 0, rect(0, 0, 4, 4), (0, 0), (0, 0));
    assert_eq!(d.px(0, 1, 1), 0x00FF_00FF);
    assert_eq!(d.px(0, 2, 0), 0x0000_00FF);
    assert_eq!(d.px(0, 0, 2), 0x0000_00FF);
}

#[test]
fn mask_clipr_reflects_back_with_split_points() {
    // r=(0,0,4,4) p0=(0,0) p1=(1,0): mr=(1,0,5,4) → mask->r (1,0,4,4) →
    // clipr (1,0,2,4), so sr.max.x moves by 2-5 and only column 0 draws
    // (draw.c:257-275).
    let mut d = Dev::new(4, 4);
    d.alloc(1, rect(0, 0, 4, 4), CHAN_RGBA32, false, rect(0, 0, 4, 4), 0xFF00_00FF);
    d.alloc(2, rect(0, 0, 4, 4), CHAN_GREY8, false, rect(0, 0, 2, 4), WHITE);
    d.draw(0, 1, 2, rect(0, 0, 4, 4), (0, 0), (1, 0));
    for y in 0..4 {
        assert_eq!(d.px(0, 0, y), 0xFF00_00FF);
        for x in 1..4 {
            assert_eq!(d.px(0, x, y), 0x0000_00FF, "({x},{y})");
        }
    }
}

#[test]
fn soverd_is_premultiplied() {
    // 50% red premultiplied (0x80,0,0,0x80) over opaque white:
    // fd = 255 - MUL(0x80, 0xFF) = 127;
    // r = MUL2(255, 0x80, 127, 0xFF) = (32640+32385+128 + 254) >> 8 = 255;
    // g = b = MUL2(255, 0, 127, 0xFF) = (32385+128 + 127) >> 8 = 127;
    // a = MUL2(255, 0x80, 127, 0xFF) = 255.
    let mut d = Dev::new(2, 1);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0x8000_0080);
    d.alloc(2, rect(0, 0, 2, 1), CHAN_RGBA32, false, rect(0, 0, 2, 1), WHITE);
    d.draw(2, 1, 0, rect(0, 0, 2, 1), (0, 0), (0, 0));
    assert_eq!(d.px(2, 0, 0), 0xFF7F_7FFF);

    // A straight-alpha source is not Plan 9: (0xFF,0,0,0x80) over white gives
    // r = MUL2(255, 255, 127, 255) = 382, stored as uchar 382 & 0xFF = 0x7E.
    d.alloc(3, rect(0, 0, 2, 1), CHAN_RGBA32, false, rect(0, 0, 2, 1), 0);
    d.load_rgba(3, rect(0, 0, 2, 1), &[0xFF00_0080, 0xFF00_0080]);
    d.alloc(4, rect(0, 0, 2, 1), CHAN_RGBA32, false, rect(0, 0, 2, 1), WHITE);
    d.draw(4, 3, 0, rect(0, 0, 2, 1), (0, 0), (0, 0));
    assert_eq!(d.px(4, 0, 0), 0x7E7F_7FFF);
}

#[test]
fn soverd_matches_drawtest_reference_over_a_grid() {
    // drawtest.c:976-1013: M = 255 - (sa*m + 127)/255,
    // c = (sc*m + dc*M + 127)/255 for every channel, premultiplied inputs.
    let src_alpha: Vec<u32> = (0..=255).step_by(5).collect();
    let masks: Vec<u32> = (0..=255).step_by(15).collect();
    let dsts = [(0u32, 0u32), (0x40, 0x80), (0x80, 0xFF), (0xFF, 0xFF), (0x10, 0x20)];
    let (w, h) = (4 * dsts.len() as i32, (src_alpha.len() * masks.len()) as i32);
    let (mut sp, mut mp, mut dp, mut want) = (vec![], vec![], vec![], vec![]);
    for &sa in &src_alpha {
        for &m in &masks {
            for sc in [0, sa / 3, sa / 2, sa] {
                for &(dc, da) in &dsts {
                    sp.push((sc << 24) | ((sc / 2) << 16) | sa);
                    mp.push(m as u8);
                    dp.push((dc << 24) | (dc << 8) | da);
                    let big_m = 255 - (sa * m + 127) / 255;
                    let f = |s: u32, d: u32| (s * m + d * big_m + 127) / 255;
                    want.push(
                        (f(sc, dc) << 24) | (f(sc / 2, 0) << 16) | (f(0, dc) << 8) | f(sa, da),
                    );
                }
            }
        }
    }
    let r = rect(0, 0, w, h);
    let mut d = Dev::new(1, 1);
    d.alloc(1, r, CHAN_RGBA32, false, r, 0);
    d.load_rgba(1, r, &sp);
    d.alloc(2, r, CHAN_GREY8, false, r, 0);
    d.load_bytes(2, r, &mp);
    d.alloc(3, r, CHAN_RGBA32, false, r, 0);
    d.load_rgba(3, r, &dp);
    d.draw(3, 1, 2, r, (0, 0), (0, 0));
    let client = d.dev.client(d.id).unwrap();
    let got = &client.image(3).unwrap().pixels;
    for (i, (&g, &e)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, e, "pixel {i}: src {:08x} mask {:02x} dst {:08x}", sp[i], mp[i], dp[i]);
    }
}

/// The twelve ops on s=(0x60,0x30,0,0x80), d=(0x20,0x40,0x80,0xC0), from the
/// byte-path calculators: alphacalc0/14/2810/3679/5/11 (draw.c:810-1049).
/// E.g. SoverD at m=0xFF: fd = 255-MUL(0x80,0xFF) = 127, r = MUL2(255,0x60,127,0x20)
/// = (24480+4064+128 + 112) >> 8 = 0x70, a = MUL2(255,0x80,127,0xC0) = 0xE0.
const OPS_FULL: [u32; 12] = [
    0x0000_0000, // Clear
    0x1020_4060, // DoutS
    0x180C_0020, // SoutD
    0x282C_407F, // DxorS
    0x1020_4060, // DinS
    0x2040_80C0, // D
    0x282C_4080, // DatopS
    0x384C_80E0, // DoverS
    0x4824_0060, // SinD
    0x5844_40C0, // SatopD
    0x6030_0080, // S
    0x7050_40E0, // SoverD
];
const OPS_HALF: [u32; 12] = [
    0x0000_0000,
    0x1830_6090,
    0x0C06_0010,
    0x2436_60A0,
    0x0810_2030,
    0x2040_80C0,
    0x1416_2040,
    0x2C46_80D0,
    0x2412_0030,
    0x3C42_60C0,
    0x3018_0040,
    0x4848_60D0,
];

#[test]
fn twelve_ops_match_the_byte_path_calculators() {
    let s = 0x6030_0080;
    let d0 = 0x2040_80C0;
    for (m, table) in [(0xFFu8, OPS_FULL), (0x80, OPS_HALF)] {
        for op in 0..12u8 {
            let mut d = Dev::new(1, 1);
            d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, false, rect(0, 0, 1, 1), s);
            d.alloc(2, rect(0, 0, 1, 1), CHAN_RGBA32, false, rect(0, 0, 1, 1), d0);
            d.alloc(
                3,
                rect(0, 0, 1, 1),
                CHAN_GREY8,
                true,
                BIG,
                u32::from_be_bytes([m, m, m, 0xFF]),
            );
            d.op(op);
            d.draw(2, 1, 3, rect(0, 0, 1, 1), (0, 0), (0, 0));
            let got = d.px(2, 0, 0);
            assert_eq!(got, table[op as usize], "op {op} m {m:#x}: {got:#010x}");
            assert!(porter_duff_close(op, s, u32::from(m), d0, got), "op {op} m {m:#x}");
        }
    }
}

/// The ops as draw.h composes them from SinD/SoutD/DinS/DoutS, in exact
/// arithmetic; memdraw's MUL chains round to within 1.5 of this.
fn porter_duff_close(op: u8, s: u32, m: u32, d: u32, got: u32) -> bool {
    let ch = |v: u32, i: u32| f64::from((v >> (24 - 8 * i)) & 0xFF);
    let (sa, da) = (ch(s, 3), ch(d, 3));
    let sam = sa * f64::from(m) / 255.0;
    let fs = if op & 8 != 0 { da } else { 0.0 } + if op & 2 != 0 { 255.0 - da } else { 0.0 };
    let fd = if op & 4 != 0 { sam } else { 0.0 } + if op & 1 != 0 { 255.0 - sam } else { 0.0 };
    (0..4).all(|i| {
        let want = (ch(s, i) * f64::from(m) / 255.0 * fs + ch(d, i) * fd) / 255.0;
        (ch(got, i) - want).abs() <= 1.5
    })
}

#[test]
fn alpha_free_and_grey_destinations() {
    // An x8r8g8b8 destination reads alpha 255, so SoutD (fs = MUL(m, 255-da)) is 0.
    let mut d = Dev::new(1, 1);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0xFF00_00FF);
    d.alloc(2, rect(0, 0, 1, 1), CHAN_XRGB32, false, rect(0, 0, 1, 1), 0x0000_FFFF);
    d.op(2);
    d.draw(2, 1, 0, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(2, 0, 0), 0x0000_00FF);

    // A k8 destination converts the source first: RGB2K(255,0,0) =
    // 156763*255 >> 19 = 76 (draw.c:10).
    d.alloc(3, rect(0, 0, 1, 1), CHAN_GREY8, false, rect(0, 0, 1, 1), 0);
    d.draw(3, 1, 0, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(3, 0, 0), 0x4C4C_4CFF);
}

#[test]
fn transparent_simple_source_and_zero_simple_mask_are_noops() {
    // draw.c:143-145 and 154-156: ops with DoutS leave dst untouched, even
    // for a straight-alpha colour whose r would otherwise wrap.
    let mut d = Dev::new(1, 1);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0xFF00_0000);
    d.alloc(2, rect(0, 0, 1, 1), CHAN_RGBA32, false, rect(0, 0, 1, 1), 0x2040_80C0);
    d.draw(2, 1, 0, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(2, 0, 0), 0x2040_80C0);
    d.alloc(3, rect(0, 0, 1, 1), CHAN_GREY8, true, BIG, 0);
    d.alloc(4, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0xFF00_00FF);
    d.draw(2, 4, 3, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(2, 0, 0), 0x2040_80C0);
    // S has no DoutS bit: the transparent source is written.
    d.op(OP_S);
    d.draw(2, 1, 0, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(2, 0, 0), 0xFF00_0000);
}

#[test]
fn no_mask_equals_the_opaque_mask() {
    let mut a = Dev::new(4, 4);
    let mut b = Dev::new(4, 4);
    for d in [&mut a, &mut b] {
        d.alloc(1, rect(0, 0, 3, 3), CHAN_RGBA32, false, rect(0, 0, 3, 3), 0x4020_1080);
        opaque_mask(d, 2);
    }
    a.draw(0, 1, 0, rect(0, 0, 4, 4), (0, 0), (5, 5));
    b.draw(0, 1, 2, rect(0, 0, 4, 4), (0, 0), (5, 5));
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(a.px(0, x, y), b.px(0, x, y), "({x},{y})");
        }
    }
}

#[test]
fn op_applies_to_the_next_draw_only_even_when_clipped() {
    let mut d = Dev::new(2, 1);
    d.alloc(1, rect(0, 0, 1, 1), CHAN_RGBA32, true, BIG, 0xFF00_00FF);
    d.op(OP_CLEAR);
    d.draw(0, 1, 0, rect(10, 10, 12, 11), (0, 0), (0, 0));
    d.draw(0, 1, 0, rect(0, 0, 1, 1), (0, 0), (0, 0));
    assert_eq!(d.px(0, 0, 0), 0xFF00_00FF, "SoverD, not Clear");
    d.op(12);
    d.draw(0, 1, 0, rect(1, 0, 2, 1), (0, 0), (0, 0));
    assert_eq!(d.px(0, 1, 0), 0x0000_00FF, "op past SoverD draws nothing");
}

#[derive(Default)]
struct Log(Vec<BlitCmd>);

struct Recording(Rc<RefCell<Log>>);

impl HostBlit for Recording {
    fn blit(&mut self, cmd: &BlitCmd, _rows: &mut Vec<u8>) -> Result<()> {
        self.0.borrow_mut().0.push(*cmd);
        Ok(())
    }

    fn blob_len(&self, _res: u32) -> Option<u64> {
        Some(4096)
    }
}

#[test]
fn host_blit_takes_the_opaque_replicated_mask() {
    let mut d = Dev::new(8, 8);
    let log = Rc::new(RefCell::new(Log::default()));
    d.dev.set_host_blit(Box::new(Recording(Rc::clone(&log))));
    let tile = rect(0, 0, 4, 4);
    d.alloc(1, tile, CHAN_XRGB32, false, tile, 0x00FF_00FF);
    d.alloc(2, tile, CHAN_RGBA32, false, tile, 0x0000_FFFF);
    d.alloc(3, tile, CHAN_RGBA32, false, rect(1, 0, 4, 4), 0xFF00_00FF);
    opaque_mask(&mut d, 4);
    d.alloc(5, rect(0, 0, 1, 1), CHAN_GREY8, true, BIG, 0x8080_80FF);
    for (img, res) in [(0, 10), (1, 11), (2, 12), (3, 13)] {
        d.dev.bind_gpu_resource(d.id, img, res).expect("bind");
    }
    let calls = || log.borrow().0.len();

    // r9-draw's 1×1 opaque mask is memdraw's Simplemask|Fullmask: copy on the host.
    d.draw(0, 1, 4, rect(2, 2, 6, 6), (0, 0), (0, 0));
    assert_eq!(calls(), 1);
    let cmd = log.borrow().0[0];
    assert_eq!((cmd.src_res, cmd.dst_res), (11, 10));
    assert_eq!((cmd.src_rect, cmd.dst_point), (tile, Point::new(2, 2)));
    assert_eq!(d.px(0, 2, 2), 0x0000_00FF, "no CPU pixel written");

    // drawclip narrows the copy: src clipr (1,0,4,4) drops the first column.
    d.op(OP_S);
    d.draw(0, 3, 4, rect(0, 0, 4, 4), (0, 0), (0, 0));
    assert_eq!(calls(), 2);
    let cmd = log.borrow().0[1];
    assert_eq!((cmd.src_rect, cmd.dst_point), (rect(1, 0, 4, 4), Point::new(1, 0)));

    // The op was reset after the host copy: SoverD of an r8g8b8a8 source
    // needs its alpha, so this one composites on the CPU.
    d.draw(0, 2, 4, rect(0, 0, 4, 4), (0, 0), (0, 0));
    assert_eq!(calls(), 2);
    assert_eq!(d.px(0, 0, 0), 0x0000_FFFF);

    // Partial coverage and a replicated source also stay on the CPU.
    d.draw(0, 1, 5, rect(4, 4, 8, 8), (0, 0), (0, 0));
    d.clip(1, true, BIG);
    d.draw(0, 1, 0, rect(4, 0, 8, 4), (0, 0), (0, 0));
    assert_eq!(calls(), 2);
    assert_eq!(d.px(0, 7, 3), 0x00FF_00FF);
    assert_eq!(OP_SOVERD, 11);
}
