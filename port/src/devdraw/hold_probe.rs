//! DRAW hold-time probe: `cargo test -p port --lib --release hold_probe -- --ignored --nocapture`.
use super::*;
extern crate std;
use std::time::Instant;

fn alloc(id: u32, rect: Rect, clipr: Rect, repl: bool, color: u32) -> Vec<u8> {
    let mut p = alloc::vec![0u8; 51];
    p[0] = b'b';
    p[1..5].copy_from_slice(&id.to_le_bytes());
    p[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
    p[14] = u8::from(repl);
    p[15..31].copy_from_slice(&rect_bytes(rect));
    p[31..47].copy_from_slice(&rect_bytes(clipr));
    p[47..51].copy_from_slice(&color.to_le_bytes());
    p
}

fn words(op: u8, w: &[i32]) -> Vec<u8> {
    let mut a = alloc::vec![op];
    for v in w {
        a.extend_from_slice(&v.to_le_bytes());
    }
    a
}

fn draw(dst: u32, src: u32, r: Rect) -> Vec<u8> {
    let mut p = alloc::vec![b'd'];
    p.extend_from_slice(&dst.to_le_bytes());
    p.extend_from_slice(&src.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&rect_bytes(r));
    for _ in 0..4 {
        p.extend_from_slice(&0i32.to_le_bytes());
    }
    p
}

#[test]
#[ignore]
fn probe() {
    let (w, h) = (1920, 1080);
    let mut dev = DrawDevice::with_screen(w as u32, h as u32);
    let root = dev.attach();
    let new = dev.walk(&root, b"new").unwrap();
    let new = dev.open(&new, ORDWR).unwrap();
    let id = qid_client(new.qid.path);
    let dir = dev.walk(&root, id.to_string().as_bytes()).unwrap();
    let data = dev.walk(&dir, b"data").unwrap();
    let mut data = dev.open(&data, OWRITE).unwrap();
    let full = Rect::from_coords(0, 0, w, h);
    let big = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);
    dev.write(&mut data, &alloc(1, full, full, false, 0x000000FF), 0).unwrap();
    dev.write(&mut data, &alloc(2, Rect::from_coords(0, 0, 1, 1), big, true, 0xFF000080), 0)
        .unwrap();
    dev.write(&mut data, &alloc(3, full, full, false, 0x00FF0080), 0).unwrap();
    let mut t = |name: &str, bytes: &[u8], n: usize| {
        let s = Instant::now();
        let r = dev.write(&mut data, bytes, 0);
        let e = s.elapsed();
        std::println!(
            "{name}: {:?} total, {:?}/msg, {n} msgs, {} bytes, {:?}",
            e,
            e / n as u32,
            bytes.len(),
            r.map(|_| ())
        );
    };
    let d1 = draw(1, 3, full);
    t("d full-screen alpha image", &d1, 1);
    t("d full-screen repl alpha tile", &draw(1, 2, full), 1);
    let many: Vec<u8> = (0..100).flat_map(|_| d1.clone()).collect();
    t("d x100", &many, 100);
    for radius in [100, 400, 1000] {
        let l = words(b'L', &[1, 0, 0, w, h, 0, 0, radius, 2, 0, 0]);
        t(&std::format!("L diag radius {radius}"), &l, 1);
    }
    let l = words(b'L', &[1, 0, 0, w, h, 0, 0, 400, 2, 0, 0]);
    let many: Vec<u8> = (0..20).flat_map(|_| l.clone()).collect();
    t("L r400 x20", &many, 20);
    t("E filled 900", &words(b'E', &[1, 2, w / 2, h / 2, 900, 900, 0, 0, 0, 0, 0]), 1);
    t("e thick 200", &words(b'e', &[1, 2, w / 2, h / 2, 900, 900, 200, 0, 0, 0, 0]), 1);
}
