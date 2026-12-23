//! W2-T2B audit tests for `port::legacy_9p` untrusted frame handling.

use port::chan::NOTAG;
use port::chan::msg::{self, Msg};
use port::chan::wire;
use port::exportfs::SimpleVfs;
use port::legacy_9p::LegacySession;

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("encode body");
    out
}

fn frame(typ: u8, tag: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + payload.len());
    out.extend_from_slice(&((7 + payload.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn request(typ: u8, tag: u16, message: &Msg) -> Vec<u8> {
    frame(typ, tag, &body(message))
}

#[test]
fn untrusted_large_tread_clamps_to_msize_without_panicking_egress_bounce() {
    let mut session = LegacySession::new(8192);
    let mut vfs = SimpleVfs::new();
    let big = vec![0x5Au8; 9000];
    vfs.add_file(b"big", &big);

    let tversion = request(
        wire::TVERSION,
        NOTAG,
        &Msg::Tversion { msize: 4096, version: b"9P2000".to_vec(), feature_mask: None },
    );
    let rversion = session.handle_frame(&tversion, &mut vfs).expect("Tversion");
    assert_eq!(rversion[4], wire::RVERSION);
    assert_eq!(session.msize(), 4096);

    let tattach = request(
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert_eq!(session.handle_frame(&tattach, &mut vfs).expect("Tattach")[4], wire::RATTACH);

    let twalk = request(
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"big".to_vec()] },
    );
    assert_eq!(session.handle_frame(&twalk, &mut vfs).expect("Twalk")[4], wire::RWALK);

    // Peer sends a small 23-byte Tread claiming count = 9000 (> BOUNCE_CAP and > msize).
    // Must not panic in BounceFrame::load, and reply frame must fit within agreed msize (4096).
    let tread = request(wire::TREAD, 3, &Msg::Tread { fid: 2, offset: 0, count: 9000 });
    let reply = session.handle_frame(&tread, &mut vfs).expect("Tread handled safely");
    assert_eq!(reply[4], wire::RREAD);
    assert!(reply.len() <= 4096, "reply {} must not exceed negotiated msize 4096", reply.len());
    let Msg::Rread { data } = msg::decode_body(wire::RREAD, &reply[7..]).expect("decode Rread") else {
        panic!("expected Rread");
    };
    assert_eq!(data.len(), 4096 - 11);
    assert_eq!(&data[..], &big[..4096 - 11]);
    assert!(session.bounce_scrubbed(), "bounce frames must stay scrubbed");
}

#[test]
fn tversion_rejects_tiny_msize_caps_large_max_msize_and_resets_fids() {
    let mut session = LegacySession::new(65536);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"f", b"hello");

    // Tiny msize (< 256) must be refused with Rerror rather than setting msize = 0/4.
    let tiny = request(
        wire::TVERSION,
        NOTAG,
        &Msg::Tversion { msize: 4, version: b"9P2000".to_vec(), feature_mask: None },
    );
    let reply = session.handle_frame(&tiny, &mut vfs).expect("tiny Tversion answered");
    assert_eq!(reply[4], wire::RERROR, "tiny msize must be refused");
    assert!(session.dialect().is_none(), "failed Tversion must not negotiate dialect");

    // Large offer + large max_msize must still clamp to bounce capacity.
    let huge = request(
        wire::TVERSION,
        NOTAG,
        &Msg::Tversion { msize: 65536, version: b"9P2000".to_vec(), feature_mask: None },
    );
    let reply = session.handle_frame(&huge, &mut vfs).expect("huge Tversion answered");
    assert_eq!(reply[4], wire::RVERSION);
    assert!(session.msize() <= 8192 + 184);

    // Attach fid 1, then re-negotiate Tversion: 9P2000 version(5) clunks all fids.
    let tattach = request(
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert_eq!(session.handle_frame(&tattach, &mut vfs).expect("Tattach")[4], wire::RATTACH);

    let reversion = request(
        wire::TVERSION,
        NOTAG,
        &Msg::Tversion { msize: 8192, version: b"9P2000".to_vec(), feature_mask: None },
    );
    assert_eq!(session.handle_frame(&reversion, &mut vfs).expect("re-Tversion")[4], wire::RVERSION);

    let walk_stale = request(
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"f".to_vec()] },
    );
    let stale_reply = session.handle_frame(&walk_stale, &mut vfs).expect("stale fid walk");
    assert_eq!(stale_reply[4], wire::RERROR, "stale fid must not survive re-Tversion");

    let open_unattached = request(wire::TOPEN, 3, &Msg::Topen { fid: 99, mode: 0 });
    let open_reply = session.handle_frame(&open_unattached, &mut vfs).expect("unattached open");
    assert_eq!(open_reply[4], wire::RERROR, "unattached fid must not open root");
}
