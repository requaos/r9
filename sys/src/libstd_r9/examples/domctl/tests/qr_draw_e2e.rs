//! End-to-end: mint a real `R9QR1` invite, encode it, and paint it through
//! `render_draw` into a recording `DrawTransport`.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::rc::Rc;

use crypto::cert::{CertFlags, DalekEd25519, MESH_CERT_VERSION, MeshCert, hash_auth_domain};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use domctl::invite::{TicketParams, build_online_ticket_invite};
use domctl::qr_iso18004::QrMatrix;
use domctl::render_draw::{QUIET_MODULES, paint_qr_draw};
use r9_draw::color::{Color, RGBA32};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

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

fn cert(seed: u8, flags: u8, serial: u32, uid: u32, groups: u64) -> MeshCert {
    let public = X25519.pubkey_from_secret(&[seed; 32]);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain("lab.r9");
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
    cert
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("r9-domctl-qr-draw-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn qr_draw_paints_a_real_r9qr1_invite_with_b_y_d_v() {
    let dir = scratch("e2e");
    let params = TicketParams {
        domain: "lab.r9",
        user: "larry-phone",
        principal_uid: 1001,
        role: "user",
        groups_mask: 0x05,
        issuer_allowed_groups: 0x2F,
        ttl_secs: 300,
        now_unix: 1_000,
        ca_kid: 1,
        ca_ed25519_pub: [0x11; 32],
        edge_cert: cert(0x31, CertFlags::NODE, 7, 0, 0),
        edge_dial: "tcp!10.0.0.1!564",
        enroll_endpoint: "https://enroll.lab.r9/v1/claim",
        invites_dir: dir.to_str().unwrap(),
    };
    let summary = build_online_ticket_invite(&params, &[0xA5; 32]).expect("invite");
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
