//! End-to-end: build a canonical `r9enroll://` invite, encode it, and paint it
//! through `render_draw` into a recording `DrawTransport`.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::rc::Rc;

use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId, RootPin};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use domctl::invite::InviteSummary;
use domctl::qr_iso18004::QrMatrix;
use domctl::render_draw::{QUIET_MODULES, paint_qr_draw};
use r9_draw::color::{Color, RGBA32};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;
use r9term_proto::enrollment::EnrollmentQr;

#[derive(Clone, Default)]
struct Recording {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

#[derive(Copy, Clone, Debug)]
struct Packet {
    op: u8,
    start: usize,
    end: usize,
}

fn parse_packets(buf: &[u8]) -> Vec<Packet> {
    let mut packets = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let op = buf[pos];
        let len = match op {
            b'b' => 51,
            b'f' => 5,
            b'd' => 45,
            b'v' => 1,
            b'y' => {
                let x0 = i32::from_le_bytes(buf[pos + 5..pos + 9].try_into().unwrap());
                let y0 = i32::from_le_bytes(buf[pos + 9..pos + 13].try_into().unwrap());
                let x1 = i32::from_le_bytes(buf[pos + 13..pos + 17].try_into().unwrap());
                let y1 = i32::from_le_bytes(buf[pos + 17..pos + 21].try_into().unwrap());
                21 + (x1 - x0).max(0) as usize * (y1 - y0).max(0) as usize * 4
            }
            other => panic!("unexpected opcode {other:#x} at {pos}"),
        };
        packets.push(Packet { op, start: pos, end: pos + len });
        pos += len;
    }
    assert_eq!(pos, buf.len());
    packets
}

fn rect_at(packet: &[u8], offset: usize) -> Rectangle {
    Rectangle::from_coords(
        i32::from_le_bytes(packet[offset..offset + 4].try_into().unwrap()),
        i32::from_le_bytes(packet[offset + 4..offset + 8].try_into().unwrap()),
        i32::from_le_bytes(packet[offset + 8..offset + 12].try_into().unwrap()),
        i32::from_le_bytes(packet[offset + 12..offset + 16].try_into().unwrap()),
    )
}

fn u32_from(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

fn canonical_summary() -> InviteSummary {
    let root = RootPin {
        domain: Domain::from_name("lab.r9"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x11; 32]),
        },
    };
    let gateway_pub = X25519.pubkey_from_secret(&[0x31; 32]);
    let invite = EnrollmentQr::online(
        root,
        "lab.r9",
        "tcp!10.0.0.1!564",
        gateway_pub,
        [0xA5; 32],
        "tcp!10.0.0.2!5640",
    )
    .expect("invite");
    InviteSummary {
        qr_uri: invite.to_uri().to_string(),
        domain: "lab.r9".into(),
        label_user: "larry-phone".into(),
        sas_digits: invite.sas_digits(),
        ttl_secs: Some(300),
        ticket_path: None,
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("r9-domctl-qr-draw-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn qr_draw_paints_a_real_canonical_invite_with_b_y_d_v() {
    let dir = scratch("e2e");
    let summary = canonical_summary();
    assert!(summary.qr_uri.starts_with("r9enroll://"));
    assert!(!summary.qr_uri.starts_with("r9enroll://v"));
    let qr = QrMatrix::encode_bytes_ecc_m(summary.qr_uri.as_bytes()).expect("qr");

    let recording = Recording::default();
    let mut display =
        Display::new(recording.clone(), Rectangle::from_coords(0, 0, 360, 320), RGBA32);
    let layout = paint_qr_draw(&mut display, &qr, &summary).expect("paint");
    assert!(layout.scale >= 1);
    assert_eq!(layout.modules, qr.size);
    assert_eq!(layout.image_rect.dx(), (qr.size + QUIET_MODULES * 2) as i32 * layout.scale);

    let bytes = recording.bytes.borrow().clone();
    let packets = parse_packets(&bytes);
    let ops: Vec<u8> = packets.iter().map(|packet| packet.op).collect();
    assert!(ops.contains(&b'b'));
    assert!(ops.contains(&b'y'));
    assert!(ops.contains(&b'd'));
    assert_eq!(ops.last(), Some(&b'v'));

    let qr_alloc = packets
        .iter()
        .find(|packet| {
            packet.op == b'b' && rect_at(&bytes[packet.start..packet.end], 15) == layout.image_rect
        })
        .expect("QR allocation");
    let alloc = &bytes[qr_alloc.start..qr_alloc.end];
    assert_eq!(u32_from(&alloc[10..14]), 0x0818_2848, "r8g8b8a8");
    assert_eq!(alloc[14], 0);
    assert_eq!(u32_from(&alloc[47..51]), Color::WHITE.0);
    let image_id = u32_from(&alloc[1..5]);
    let first_y = packets
        .iter()
        .find(|packet| packet.op == b'y' && packet.start > qr_alloc.start)
        .expect("QR pixel upload");
    assert!(qr_alloc.start < first_y.start);

    let mut pixels = vec![0u8; (layout.image_rect.dx() * layout.image_rect.dy() * 4) as usize];
    let mut saw_load = false;
    for packet in packets.iter().skip_while(|packet| packet.start <= qr_alloc.start) {
        if packet.op != b'y' {
            break;
        }
        let raw = &bytes[packet.start..packet.end];
        if u32::from_le_bytes(raw[1..5].try_into().unwrap()) != image_id {
            continue;
        }
        saw_load = true;
        let r = rect_at(raw, 5);
        let side = layout.image_rect.dx();
        for y in 0..r.dy() {
            let src = 21 + (y * r.dx() * 4) as usize;
            let dst = (((r.min.y + y) * side + r.min.x) * 4) as usize;
            let len = (r.dx() * 4) as usize;
            pixels[dst..dst + len].copy_from_slice(&raw[src..src + len]);
        }
    }
    assert!(saw_load, "QR pixels were never uploaded");
    let side = layout.image_rect.dx();
    assert_eq!(&pixels[..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
    for (mx, my) in [(0usize, 0usize), (1, 0), (2, 0), (3, 0), (0, 1), (6, 6)] {
        let r = layout.image_module_rect(mx, my);
        let index = ((r.min.y * side + r.min.x) * 4) as usize;
        let expected =
            if qr.get(mx, my) { [0xFF, 0x00, 0x00, 0x00] } else { [0xFF, 0xFF, 0xFF, 0xFF] };
        assert_eq!(&pixels[index..index + 4], &expected, "module ({mx},{my})");
        assert_eq!(layout.module_rect(mx, my).dx(), layout.scale);
    }

    let composite = packets
        .iter()
        .find(|packet| {
            packet.op == b'd'
                && u32::from_le_bytes(bytes[packet.start + 1..packet.start + 5].try_into().unwrap())
                    == 0
                && u32::from_le_bytes(bytes[packet.start + 5..packet.start + 9].try_into().unwrap())
                    == image_id
                && rect_at(&bytes[packet.start..packet.end], 13) == layout.dest_rect
        })
        .expect("QR composite onto screen");
    assert_eq!(bytes[composite.start], b'd');

    let _ = fs::remove_dir_all(dir);
}
