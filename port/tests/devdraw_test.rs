//! Host pins for the `#i` (`/dev/draw`) core (Phase 14, GFX-01/GFX-04).
//!
//! The tests drive the synthetic tree and the binary opcode stream, then
//! read pixels back from the pure-safe framebuffer/images.  The GFX-04
//! pins prove the host-blit route reads no CPU pixels when both images
//! carry a resource id, and that removing either binding falls back to
//! the software compositor.

use std::cell::RefCell;
use std::rc::Rc;

use port::Result;
use port::dat::{ORDWR, OREAD, OWRITE};
use port::devdraw::{
    BlitCmd, CHAN_RGBA32, CHAN_XRGB32, DrawDevice, HostBlit, Image, NODE_CLIENTDIR, NODE_CTL,
    NODE_DATA, NODE_REFRESH, OP_SOVERD, Rect, qid_path,
};

const RED: u32 = 0xFF00_00FF;
const GREEN: u32 = 0x00FF_00FF;
const BLUE: u32 = 0x0000_FFFF;
const BLACK: u32 = 0x0000_00FF;

fn new_client(dev: &mut DrawDevice) -> (u32, port::dat::Chan) {
    let root = dev.attach();
    let new = dev.walk(&root, b"new").expect("walk new");
    let mut new = dev.open(&new, ORDWR).expect("open new");
    let mut buf = [0u8; 144];
    let n = dev.read(&mut new, &mut buf, 0).expect("read client info");
    let text = String::from_utf8_lossy(&buf[..n as usize]);
    let id: u32 = text.split_ascii_whitespace().next().unwrap().parse().unwrap();
    assert_eq!(dev.client_count(), id as usize);
    (id, new)
}

fn open_file(dev: &mut DrawDevice, id: u32, name: &[u8], mode: u32) -> port::dat::Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, id.to_string().as_bytes()).expect("walk client");
    let file = dev.walk(&dir, name).expect("walk file");
    dev.open(&file, mode).expect("open file")
}

fn alloc_packet(id: u32, w: i32, h: i32, chan: u32, repl: bool, clip: Rect, color: u32) -> Vec<u8> {
    let mut p = vec![0u8; 51];
    p[0] = b'b';
    p[1..5].copy_from_slice(&id.to_le_bytes());
    p[10..14].copy_from_slice(&chan.to_le_bytes());
    p[14] = u8::from(repl);
    p[15..19].copy_from_slice(&0i32.to_le_bytes());
    p[19..23].copy_from_slice(&0i32.to_le_bytes());
    p[23..27].copy_from_slice(&w.to_le_bytes());
    p[27..31].copy_from_slice(&h.to_le_bytes());
    p[31..35].copy_from_slice(&clip.min.x.to_le_bytes());
    p[35..39].copy_from_slice(&clip.min.y.to_le_bytes());
    p[39..43].copy_from_slice(&clip.max.x.to_le_bytes());
    p[43..47].copy_from_slice(&clip.max.y.to_le_bytes());
    p[47..51].copy_from_slice(&color.to_le_bytes());
    p
}

fn load_packet(id: u32, x: i32, y: i32, w: i32, h: i32, pixels: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 21 + pixels.len()];
    p[0] = b'y';
    p[1..5].copy_from_slice(&id.to_le_bytes());
    p[5..9].copy_from_slice(&x.to_le_bytes());
    p[9..13].copy_from_slice(&y.to_le_bytes());
    p[13..17].copy_from_slice(&(x + w).to_le_bytes());
    p[17..21].copy_from_slice(&(y + h).to_le_bytes());
    p[21..].copy_from_slice(pixels);
    p
}

fn draw_packet(dst: u32, src: u32, mask: u32, r: Rect, p0: (i32, i32), p1: (i32, i32)) -> Vec<u8> {
    let mut p = vec![0u8; 45];
    p[0] = b'd';
    p[1..5].copy_from_slice(&dst.to_le_bytes());
    p[5..9].copy_from_slice(&src.to_le_bytes());
    p[9..13].copy_from_slice(&mask.to_le_bytes());
    p[13..17].copy_from_slice(&r.min.x.to_le_bytes());
    p[17..21].copy_from_slice(&r.min.y.to_le_bytes());
    p[21..25].copy_from_slice(&r.max.x.to_le_bytes());
    p[25..29].copy_from_slice(&r.max.y.to_le_bytes());
    p[29..33].copy_from_slice(&p0.0.to_le_bytes());
    p[33..37].copy_from_slice(&p0.1.to_le_bytes());
    p[37..41].copy_from_slice(&p1.0.to_le_bytes());
    p[41..45].copy_from_slice(&p1.1.to_le_bytes());
    p
}

fn clip_packet(id: u32, repl: bool, clip: Rect) -> Vec<u8> {
    let mut p = vec![0u8; 22];
    p[0] = b'c';
    p[1..5].copy_from_slice(&id.to_le_bytes());
    p[5] = u8::from(repl);
    p[6..10].copy_from_slice(&clip.min.x.to_le_bytes());
    p[10..14].copy_from_slice(&clip.min.y.to_le_bytes());
    p[14..18].copy_from_slice(&clip.max.x.to_le_bytes());
    p[18..22].copy_from_slice(&clip.max.y.to_le_bytes());
    p
}

/// One r8g8b8a8 pixel in Plan 9 memory order: the little-endian word, A,B,G,R.
fn rgba(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [a, b, g, r]
}

#[derive(Default)]
struct BlitLog {
    calls: Vec<BlitCmd>,
}

struct RecordingBlit {
    log: Rc<RefCell<BlitLog>>,
}

impl HostBlit for RecordingBlit {
    fn blit(&mut self, cmd: &BlitCmd, _rows: &mut Vec<u8>) -> Result<()> {
        self.log.borrow_mut().calls.push(*cmd);
        Ok(())
    }

    fn blob_len(&self, _res: u32) -> Option<u64> {
        Some(4096)
    }
}

#[test]
fn new_allocates_an_isolated_client_and_its_tree() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _new) = new_client(&mut dev);
    assert_eq!(id, 1);

    let root = dev.attach();
    let dir = dev.walk(&root, b"1").expect("numeric client dir");
    assert_eq!(dir.qid.path, qid_path(id, NODE_CLIENTDIR));
    assert_eq!(dir.qid.typ, 0x80);
    for (name, node) in [(b"ctl".as_slice(), NODE_CTL), (b"data".as_slice(), NODE_DATA)] {
        let file = dev.walk(&dir, name).expect("file");
        assert_eq!(file.qid.path, qid_path(id, node));
    }
    let refresh = dev.walk(&dir, b"refresh").expect("refresh");
    assert_eq!(refresh.qid.path, qid_path(id, NODE_REFRESH));
    assert!(dev.walk(&dir, b"bogus").is_err());

    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    assert!(dev.write(&mut data, b"v", 0).is_ok());
    assert!(dev.write(&mut data, b"b", 0).is_ok(), "a short packet is buffered");
    assert_eq!(dev.client_count(), 1);
}

#[test]
fn alloc_load_draw_and_flush_are_pixel_exact() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let full = Rect::from_coords(0, 0, 2, 2);

    dev.write(&mut data, &alloc_packet(1, 2, 2, CHAN_RGBA32, false, full, RED), 0)
        .expect("alloc src");
    dev.write(&mut data, &alloc_packet(2, 2, 2, CHAN_RGBA32, false, full, BLUE), 0)
        .expect("alloc dst");
    let green: Vec<u8> = [rgba(0, 255, 0, 255); 4].concat();
    dev.write(&mut data, &load_packet(1, 0, 0, 2, 2, &green), 0).expect("load green");

    let src = Rect::from_coords(0, 0, 2, 2);
    dev.write(&mut data, &draw_packet(2, 1, 0, src, (0, 0), (0, 0)), 0).expect("draw to image");
    {
        let client = dev.client(id).unwrap();
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(client.pixel(2, x, y), Some(GREEN), "CPU memdraw at {x},{y}");
        }
    }

    dev.write(&mut data, &draw_packet(0, 2, 0, src, (0, 0), (0, 0)), 0).expect("draw to screen");
    dev.write(&mut data, &[b'D', 1], 0).expect("2-byte D debug toggle");
    {
        let client = dev.client(id).unwrap();
        assert_eq!(client.framebuffer().pixel(0, 0), Some(GREEN));
        assert_eq!(client.framebuffer().pixel(1, 1), Some(GREEN));
        assert_eq!(client.framebuffer().pixel(2, 0), Some(BLACK));
    }

    dev.write(&mut data, b"v", 0).expect("flush");
    assert!(dev.client_mut(id).unwrap().take_dirty().is_empty());
    let mut refresh = open_file(&mut dev, id, b"refresh", OREAD);
    let mut rects = [0u8; 20];
    assert!(dev.read(&mut refresh, &mut rects, 0).is_err(), "a flush queues no refresh record");

    dev.close(&new);
    dev.close(&data);
    dev.close(&refresh);
    assert_eq!(dev.client_count(), 0, "the last close drops the client");
}

#[test]
fn uncompressed_load_writes_the_screen_directly() {
    let mut dev = DrawDevice::with_screen(2, 2);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let green: Vec<u8> = [rgba(0, 255, 0, 255); 4].concat();
    dev.write(&mut data, &load_packet(0, 0, 0, 2, 1, &green[..8]), 0).expect("load top");
    let red: Vec<u8> = [rgba(255, 0, 0, 255); 2].concat();
    dev.write(&mut data, &load_packet(0, 0, 1, 2, 1, &red), 0).expect("load bottom");
    dev.write(&mut data, b"v", 0).expect("flush");
    let client = dev.client(id).unwrap();
    for (x, y) in [(0, 0), (1, 0)] {
        assert_eq!(client.framebuffer().pixel(x, y), Some(GREEN));
    }
    for (x, y) in [(0, 1), (1, 1)] {
        assert_eq!(client.framebuffer().pixel(x, y), Some(RED));
    }
}

#[test]
fn clip_and_repl_limit_the_drawn_rectangle() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    // libdraw allocimage gives a replicated image this clipr.
    let big = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);
    dev.write(&mut data, &alloc_packet(1, 1, 1, CHAN_RGBA32, true, big, RED), 0)
        .expect("alloc replicated tile");
    let clip = Rect::from_coords(1, 1, 3, 3);
    dev.write(&mut data, &clip_packet(0, false, clip), 0).expect("clip screen");
    dev.write(&mut data, &draw_packet(0, 1, 0, Rect::from_coords(0, 0, 4, 4), (0, 0), (0, 0)), 0)
        .expect("draw");
    let client = dev.client(id).unwrap();
    assert_eq!(client.framebuffer().pixel(1, 1), Some(RED));
    assert_eq!(client.framebuffer().pixel(2, 2), Some(RED));
    assert_eq!(client.framebuffer().pixel(0, 0), Some(BLACK));
    assert_eq!(client.framebuffer().pixel(3, 3), Some(BLACK));
}

#[test]
fn gfx04_host_blit_is_zero_cpu_copy_and_falls_back_cleanly() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let full = Rect::from_coords(0, 0, 2, 2);
    // An opaque (alpha-free) source, so SoverD reduces to the host copy.
    dev.write(&mut data, &alloc_packet(1, 2, 2, CHAN_XRGB32, false, full, GREEN), 0).unwrap();
    dev.write(&mut data, &alloc_packet(2, 2, 2, CHAN_RGBA32, false, full, BLUE), 0).unwrap();
    dev.bind_gpu_resource(id, 1, 7).expect("bind src");
    dev.bind_gpu_resource(id, 2, 9).expect("bind dst");
    assert_eq!(dev.client(id).unwrap().image(1).unwrap().gpu_res_id, Some(7));
    assert_eq!(dev.client(id).unwrap().image(2).unwrap().gpu_res_id, Some(9));

    let log = Rc::new(RefCell::new(BlitLog::default()));
    dev.set_host_blit(Box::new(RecordingBlit { log: Rc::clone(&log) }));
    let draw = draw_packet(2, 1, 0, full, (0, 0), (0, 0));
    dev.write(&mut data, &draw, 0).expect("host blit");
    {
        let calls = log.borrow();
        assert_eq!(calls.calls.len(), 1);
        let call = calls.calls[0];
        assert_eq!((call.src_res, call.dst_res), (7, 9));
        assert_eq!(call.src_rect, full);
        assert_eq!(call.dst_point, port::devdraw::Point::new(0, 0));
        // The source image's layout: two 4-byte pixels to a row, from (0, 0).
        assert_eq!((call.src_stride, call.src_origin), (8, port::devdraw::Point::new(0, 0)));
    }
    {
        let client = dev.client(id).unwrap();
        assert_eq!(client.pixel(2, 0, 0), Some(BLUE), "no CPU pixel was written");
        assert_eq!(client.pixel(2, 1, 1), Some(BLUE));
    }

    dev.unbind_gpu_resource(id, 1).expect("unbind src");
    dev.write(&mut data, &draw, 0).expect("fallback");
    assert_eq!(log.borrow().calls.len(), 1, "no second host blit");
    assert_eq!(dev.client(id).unwrap().pixel(2, 0, 0), Some(GREEN), "CPU memdraw fallback");

    dev.bind_gpu_resource(id, 0, 11).expect("screen binding");
    assert_eq!(dev.client(id).unwrap().screen().gpu_res_id, Some(11));
}

#[test]
fn compressed_y_stream_loads_pixels() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let full = Rect::from_coords(0, 0, 2, 2);
    dev.write(&mut data, &alloc_packet(1, 2, 2, CHAN_RGBA32, false, full, BLACK), 0).unwrap();

    let mut compressed = Vec::new();
    compressed.push(128 + 7);
    compressed.extend_from_slice(&[rgba(255, 0, 0, 255); 2].concat());
    compressed.push(128 + 7);
    compressed.extend_from_slice(&[rgba(0, 255, 0, 255); 2].concat());
    let mut packet = vec![0u8; 21];
    packet[0] = b'Y';
    packet[1..5].copy_from_slice(&1u32.to_le_bytes());
    packet[5..9].copy_from_slice(&0i32.to_le_bytes());
    packet[9..13].copy_from_slice(&0i32.to_le_bytes());
    packet[13..17].copy_from_slice(&2i32.to_le_bytes());
    packet[17..21].copy_from_slice(&2i32.to_le_bytes());
    packet.extend_from_slice(&compressed);
    dev.write(&mut data, &packet, 0).expect("compressed load");
    let client = dev.client(id).unwrap();
    assert_eq!(client.pixel(1, 0, 0), Some(RED));
    assert_eq!(client.pixel(1, 1, 1), Some(GREEN));

    // A match run copies the preceding pixel (offset 4, length 4).
    let one = Rect::from_coords(0, 0, 2, 1);
    dev.write(&mut data, &alloc_packet(2, 2, 1, CHAN_RGBA32, false, one, BLACK), 0).unwrap();
    let mut compressed = Vec::new();
    compressed.push(128 + 3);
    compressed.extend_from_slice(&rgba(255, 0, 0, 255));
    compressed.push(4);
    compressed.push(3);
    let mut packet = vec![0u8; 21];
    packet[0] = b'Y';
    packet[1..5].copy_from_slice(&2u32.to_le_bytes());
    packet[5..9].copy_from_slice(&0i32.to_le_bytes());
    packet[9..13].copy_from_slice(&0i32.to_le_bytes());
    packet[13..17].copy_from_slice(&2i32.to_le_bytes());
    packet[17..21].copy_from_slice(&1i32.to_le_bytes());
    packet.extend_from_slice(&compressed);
    dev.write(&mut data, &packet, 0).expect("match run");
    assert_eq!(dev.client(id).unwrap().pixel(2, 0, 0), Some(RED));
    assert_eq!(dev.client(id).unwrap().pixel(2, 1, 0), Some(RED));
}

#[test]
fn a_packet_split_across_writes_still_applies() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let packet = alloc_packet(1, 2, 2, CHAN_RGBA32, false, Rect::from_coords(0, 0, 2, 2), RED);
    dev.write(&mut data, &packet[..10], 0).unwrap();
    assert!(dev.client(id).unwrap().image(1).is_none());
    dev.write(&mut data, &packet[10..], 0).unwrap();
    assert_eq!(dev.client(id).unwrap().image(1).unwrap().pixel(0, 0), Some(RED));
}

#[test]
fn named_images_publish_and_attach() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let one = Rect::from_coords(0, 0, 1, 1);
    dev.write(&mut data, &alloc_packet(1, 1, 1, CHAN_RGBA32, false, one, RED), 0).unwrap();
    let mut publish = vec![b'N', 0, 0, 0, 0, 1, 3];
    publish[1..5].copy_from_slice(&1u32.to_le_bytes());
    publish.extend_from_slice(b"win");
    dev.write(&mut data, &publish, 0).expect("publish");
    let mut attach = vec![b'n', 0, 0, 0, 0, 3];
    attach[1..5].copy_from_slice(&2u32.to_le_bytes());
    attach.extend_from_slice(b"win");
    dev.write(&mut data, &attach, 0).expect("attach");
    assert_eq!(dev.client(id).unwrap().image(2).unwrap().pixel(0, 0), Some(RED));

    publish[5] = 0;
    dev.write(&mut data, &publish, 0).expect("unpublish");
    attach[1..5].copy_from_slice(&3u32.to_le_bytes());
    assert!(dev.write(&mut data, &attach, 0).is_err());
}

#[test]
fn malformed_packets_are_refused() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    assert!(dev.write(&mut data, &[b'f', 9, 0, 0, 0], 0).is_err());
    assert!(
        dev.write(
            &mut data,
            &alloc_packet(1, 2, 2, 0x9999, false, Rect::from_coords(0, 0, 2, 2), RED),
            0
        )
        .is_err()
    );
    // devdraw.c:1845 keeps any op byte; memimagedraw:121 skips the draw.
    assert!(dev.write(&mut data, &[b'O', 12], 0).is_ok());
    assert!(
        dev.write(
            &mut data,
            &draw_packet(0, 1, 0, Rect::from_coords(0, 0, 1, 1), (0, 0), (0, 0)),
            0,
        )
        .is_err()
    );
    assert!(
        dev.write(
            &mut data,
            &alloc_packet(1, 2, 2, CHAN_RGBA32, false, Rect::from_coords(0, 0, 2, 2), RED),
            0,
        )
        .is_ok()
    );
    assert!(
        dev.write(
            &mut data,
            &alloc_packet(1, 2, 2, CHAN_RGBA32, false, Rect::from_coords(0, 0, 2, 2), RED),
            0,
        )
        .is_err()
    );
}

#[test]
fn image_geometry_and_bind_api() {
    let mut dev = DrawDevice::with_screen(4, 4);
    let (id, _new) = new_client(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    let full = Rect::from_coords(0, 0, 2, 3);
    dev.write(&mut data, &alloc_packet(4, 2, 3, CHAN_RGBA32, false, full, RED), 0).expect("alloc");
    let mut client = dev.client_mut(id).unwrap();
    assert_eq!(client.image(4).unwrap().rect.dx(), 2);
    assert_eq!(client.image(4).unwrap().rect.dy(), 3);
    assert!(client.bind_gpu_resource(4, 42).is_ok());
    assert_eq!(client.image(4).unwrap().gpu_res_id, Some(42));
    assert!(client.unbind_gpu_resource(4).is_ok());
    assert_eq!(client.image(4).unwrap().gpu_res_id, None);
    assert!(client.bind_gpu_resource(99, 1).is_err());
}

#[test]
fn image_struct_carries_an_optional_host_resource() {
    let image = Image {
        id: 1,
        rect: Rect::from_coords(0, 0, 1, 1),
        clipr: Rect::from_coords(0, 0, 1, 1),
        repl: false,
        origin: port::devdraw::Point::new(0, 0),
        chan: CHAN_RGBA32,
        format: port::devdraw::PixelFormat::RGBA32,
        gpu_res_id: Some(5),
        pixels: vec![RED],
    };
    assert_eq!(image.gpu_res_id, Some(5));
    assert_eq!(OP_SOVERD, 11);
}
