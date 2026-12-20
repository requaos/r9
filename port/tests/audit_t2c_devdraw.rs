//! W2-T2C security & arithmetic audit tests for `port::devdraw`.

use port::Result;
use port::dat::{ORDWR, OWRITE};
use port::devdraw::{BlitCmd, CHAN_RGBA32, DrawDevice, HostBlit, Rect};

struct NoopBlit;

impl HostBlit for NoopBlit {
    fn blit(&mut self, _cmd: &BlitCmd, _rows: &mut Vec<u8>) -> Result<()> {
        Ok(())
    }

    fn blob_len(&self, _res: u32) -> Option<u64> {
        Some(4096)
    }
}

fn open_client(dev: &mut DrawDevice) -> (u32, port::dat::Chan, port::dat::Chan) {
    let root = dev.attach();
    let new = dev.walk(&root, b"new").expect("walk new");
    let mut new = dev.open(&new, ORDWR).expect("open new");
    let mut buf = [0u8; 144];
    let n = dev.read(&mut new, &mut buf, 0).expect("read ctl");
    let id: u32 =
        core::str::from_utf8(&buf[..n as usize]).unwrap().split_ascii_whitespace().next().unwrap().parse().unwrap();
    let dir = dev.walk(&root, id.to_string().as_bytes()).expect("walk client");
    let data = dev.walk(&dir, b"data").expect("walk data");
    let data = dev.open(&data, OWRITE).expect("open data");
    (id, new, data)
}

fn alloc_packet(id: u32, r: Rect, clip: Rect, repl: bool, color: u32) -> [u8; 51] {
    let mut p = [0u8; 51];
    p[0] = b'b';
    p[1..5].copy_from_slice(&id.to_le_bytes());
    p[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
    p[14] = u8::from(repl);
    p[15..19].copy_from_slice(&r.min.x.to_le_bytes());
    p[19..23].copy_from_slice(&r.min.y.to_le_bytes());
    p[23..27].copy_from_slice(&r.max.x.to_le_bytes());
    p[27..31].copy_from_slice(&r.max.y.to_le_bytes());
    p[31..35].copy_from_slice(&clip.min.x.to_le_bytes());
    p[35..39].copy_from_slice(&clip.min.y.to_le_bytes());
    p[39..43].copy_from_slice(&clip.max.x.to_le_bytes());
    p[43..47].copy_from_slice(&clip.max.y.to_le_bytes());
    p[47..51].copy_from_slice(&color.to_le_bytes());
    p
}

#[test]
fn alloc_and_load_reject_i32_and_usize_rect_overflows_without_panic() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (_id, _new, mut data) = open_client(&mut dev);

    // min_x <= max_x, yet max_x - min_x overflows i32.
    let huge_span = Rect::from_coords(-1_500_000_000, 0, 1_500_000_000, 1);
    let bad_alloc = alloc_packet(1, huge_span, huge_span, false, 0xFF00_00FF);
    assert!(dev.write(&mut data, &bad_alloc, 0).is_err(), "overflowing rect span must fail");

    // Valid small image 1.
    let small = Rect::from_coords(0, 0, 2, 2);
    dev.write(&mut data, &alloc_packet(1, small, small, false, 0xFF00_00FF), 0)
        .expect("valid alloc");

    // Uncompressed 'y' with i32 span overflow.
    let mut bad_y = vec![0u8; 25];
    bad_y[0] = b'y';
    bad_y[1..5].copy_from_slice(&1u32.to_le_bytes());
    bad_y[5..9].copy_from_slice(&(-1_500_000_000i32).to_le_bytes());
    bad_y[9..13].copy_from_slice(&0i32.to_le_bytes());
    bad_y[13..17].copy_from_slice(&1_500_000_000i32.to_le_bytes());
    bad_y[17..21].copy_from_slice(&1i32.to_le_bytes());
    assert!(dev.write(&mut data, &bad_y, 0).is_err(), "'y' i32 span overflow must fail");

    // Uncompressed 'y' with usize multiplication overflow (i32::MAX * i32::MAX * 4).
    bad_y[5..9].copy_from_slice(&0i32.to_le_bytes());
    bad_y[9..13].copy_from_slice(&0i32.to_le_bytes());
    bad_y[13..17].copy_from_slice(&i32::MAX.to_le_bytes());
    bad_y[17..21].copy_from_slice(&i32::MAX.to_le_bytes());
    assert!(dev.write(&mut data, &bad_y, 0).is_err(), "'y' usize byte count overflow must fail");

    // Compressed 'Y' with out-of-bounds rect must reject immediately rather than wedging pending.
    bad_y[0] = b'Y';
    assert!(dev.write(&mut data, &bad_y, 0).is_err(), "'Y' out-of-bounds rect must fail");
}

#[test]
fn origin_and_draw_packets_handle_extreme_coordinates_without_overflow() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (_id, _new, mut data) = open_client(&mut dev);
    let small = Rect::from_coords(0, 0, 2, 2);
    dev.write(&mut data, &alloc_packet(1, small, small, false, 0x00FF_00FF), 0).unwrap();
    dev.write(&mut data, &alloc_packet(2, small, small, false, 0x0000_FFFF), 0).unwrap();

    // 'o' with min.x = i32::MAX overflows min.x + dx (= i32::MAX + 2).
    let mut origin = [0u8; 21];
    origin[0] = b'o';
    origin[1..5].copy_from_slice(&1u32.to_le_bytes());
    origin[5..9].copy_from_slice(&i32::MAX.to_le_bytes());
    origin[9..13].copy_from_slice(&0i32.to_le_bytes());
    assert!(dev.write(&mut data, &origin, 0).is_err(), "origin overflow must be rejected");

    // 'd' draw with r.min.x = i32::MIN and p0.x = i32::MAX, p1.x = i32::MAX:
    // area intersects screen to (0,0,2,2), where (x - r.min.x) and p0.x + delta overflow i32.
    let mut draw = [0u8; 45];
    draw[0] = b'd';
    draw[1..5].copy_from_slice(&0u32.to_le_bytes()); // dst = screen
    draw[5..9].copy_from_slice(&1u32.to_le_bytes()); // src = 1
    draw[9..13].copy_from_slice(&2u32.to_le_bytes()); // mask = 2
    draw[13..17].copy_from_slice(&i32::MIN.to_le_bytes());
    draw[17..21].copy_from_slice(&0i32.to_le_bytes());
    draw[21..25].copy_from_slice(&2i32.to_le_bytes());
    draw[25..29].copy_from_slice(&2i32.to_le_bytes());
    draw[29..33].copy_from_slice(&i32::MAX.to_le_bytes());
    draw[33..37].copy_from_slice(&0i32.to_le_bytes());
    draw[37..41].copy_from_slice(&i32::MAX.to_le_bytes());
    draw[41..45].copy_from_slice(&0i32.to_le_bytes());
    assert!(dev.write(&mut data, &draw, 0).is_ok(), "out-of-range sample coords clip safely");

    // HostBlit path with extreme coordinates must also not panic on i32 overflow.
    dev.set_host_blit(Box::new(NoopBlit));
    dev.bind_gpu_resource(1, 0, 10).unwrap();
    dev.bind_gpu_resource(1, 1, 11).unwrap();
    draw[9..13].copy_from_slice(&0u32.to_le_bytes()); // no mask -> HostBlit path
    let _ = dev.write(&mut data, &draw, 0);
}

#[test]
fn unsupported_opcode_does_not_wedge_subsequent_stream_writes() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _new, mut data) = open_client(&mut dev);

    assert!(dev.write(&mut data, b"Z", 0).is_err(), "unknown opcode must fail");

    let small = Rect::from_coords(0, 0, 2, 2);
    dev.write(&mut data, &alloc_packet(1, small, small, false, 0xFF00_00FF), 0)
        .expect("stream must recover after a rejected opcode");
    assert!(dev.client(id).unwrap().image(1).is_some());
}

#[test]
fn freeing_published_image_severs_cross_client_named_links() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (owner_id, _owner_new, mut owner_data) = open_client(&mut dev);
    let (_guest_id, _guest_new, mut guest_data) = open_client(&mut dev);

    let r = Rect::from_coords(0, 0, 2, 2);
    // Owner allocates image 1 (RED) and publishes it as "win.1".
    dev.write(&mut owner_data, &alloc_packet(1, r, r, false, 0xFF00_00FF), 0).unwrap();
    let mut pub_pkt = vec![b'N', 1, 0, 0, 0, 1, 5];
    pub_pkt.extend_from_slice(b"win.1");
    dev.write(&mut owner_data, &pub_pkt, 0).unwrap();

    // Guest attaches "win.1" as local image 1.
    let mut att_pkt = vec![b'n', 1, 0, 0, 0, 5];
    att_pkt.extend_from_slice(b"win.1");
    dev.write(&mut guest_data, &att_pkt, 0).unwrap();

    // Owner frees image 1, then allocates a private image reusing id 1 (BLUE).
    dev.write(&mut owner_data, &[b'f', 1, 0, 0, 0], 0).unwrap();
    dev.write(&mut owner_data, &alloc_packet(1, r, r, false, 0x0000_FFFF), 0).unwrap();

    // Guest writes GREEN pixels into its stale local image 1; owner's new image 1 must stay BLUE.
    let mut load = vec![0u8; 21 + 16];
    load[0] = b'y';
    load[1..5].copy_from_slice(&1u32.to_le_bytes());
    load[13..17].copy_from_slice(&2i32.to_le_bytes());
    load[17..21].copy_from_slice(&2i32.to_le_bytes());
    for px in load[21..].chunks_exact_mut(4) {
        px.copy_from_slice(&[0x00, 0xFF, 0x00, 0xFF]);
    }
    dev.write(&mut guest_data, &load, 0).unwrap();

    assert_eq!(
        dev.client(owner_id).unwrap().pixel(1, 0, 0),
        Some(0x0000_FFFF),
        "stale named_link must not clobber a reallocated image id"
    );
}
