//! The legacy gateway and `RFNOLEGACY` pins (DIST-07, D-10, RFC §§9.2/10).
//!
//! The gateway pins cover the four legacy dialect strings, the bounce-frame
//! scrub cycle (zeroize + the registered arch cache-clean hook), and the
//! extension-free legacy `Rversion`.  The containment pins cover
//! `Chan::untrusted_wire` surviving `dup`/`op_clone` and the `no_legacy`
//! refusal at walk, open and bind.


use port::chan::msg::{self, Msg};
use port::chan::NOTAG;
use port::chan::wire;
use port::dat::{Chan, DEV_PIPE, OREAD, Qid, QTDIR};
use port::exportfs::{ExportVfs, SimpleVfs};
use port::legacy_9p::{
    BounceFrame, LegacyDialect, LegacySession, cache_clean_count, mark_untrusted,
    set_cache_clean_hook,
};
use port::namec;
use port::pgrp::Pgrp;

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn rversion_body(msize: u32, version: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&msize.to_le_bytes());
    out.extend_from_slice(&(version.len() as u16).to_le_bytes());
    out.extend_from_slice(version);
    out
}

fn request(typ: u8, tag: u16, message: &Msg) -> Vec<u8> {
    frame(typ, tag, &body(message))
}

fn reply_body(frame: &[u8]) -> &[u8] {
    &frame[7..]
}

#[test]
fn legacy_dialects_are_exactly_the_four_cleartext_strings() {
    for (version, dialect) in [
        (&b"9P2000"[..], LegacyDialect::P9p2000),
        (&b"9P2000.u"[..], LegacyDialect::P9p2000u),
        (&b"9P2000.e"[..], LegacyDialect::P9p2000e),
        (&b"9P2000.L"[..], LegacyDialect::P9p2000L),
    ] {
        assert_eq!(LegacyDialect::from_version(version), Some(dialect));
        assert_eq!(dialect.version(), version);
    }
    assert_eq!(LegacyDialect::from_version(b"9P2000.aead"), None);
    assert_eq!(LegacyDialect::from_version(b"9P2000.U"), None);
    assert_eq!(LegacyDialect::from_version(b""), None);
}

#[test]
fn legacy_session_negotiates_without_the_aead_epoch_tail_and_scrubs_every_frame() {
    let before = cache_clean_count();
    let mut session = LegacySession::new(8192);
    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"hello", b"hello from the gateway");
    let root = vfs.root_qid();

    let version = frame(
        wire::TVERSION,
        NOTAG,
        &rversion_body(8192, b"9P2000.u"),
    );
    let reply = session.handle_frame(&version, &mut vfs).expect("Tversion answers");
    assert_eq!(reply[4], wire::RVERSION);
    assert_eq!(reply_body(&reply), &rversion_body(8192, b"9P2000.u")[..]);
    assert_eq!(LegacyDialect::from_version(b"9P2000.u"), Some(LegacyDialect::P9p2000u));

    let attach = request(
        wire::TATTACH,
        1,
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    let reply = session.handle_frame(&attach, &mut vfs).expect("Tattach answers");
    assert_eq!(reply[4], wire::RATTACH);
    assert_eq!(msg::decode_body(wire::RATTACH, reply_body(&reply)).unwrap(), Msg::Rattach { qid: root });

    let walk = request(
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"hello".to_vec()] },
    );
    let reply = session.handle_frame(&walk, &mut vfs).expect("Twalk answers");
    assert_eq!(reply[4], wire::RWALK);
    assert_eq!(
        msg::decode_body(wire::RWALK, reply_body(&reply)).unwrap(),
        Msg::Rwalk { wqid: vec![file] }
    );

    let read = request(wire::TREAD, 3, &Msg::Tread { fid: 2, offset: 0, count: 64 });
    let reply = session.handle_frame(&read, &mut vfs).expect("Tread answers");
    assert_eq!(reply[4], wire::RREAD);
    assert_eq!(
        msg::decode_body(wire::RREAD, reply_body(&reply)).unwrap(),
        Msg::Rread { data: b"hello from the gateway".to_vec() }
    );

    assert_eq!(session.scrub_cycles(), 8, "four frames, ingress and egress each");
    assert!(session.bounce_scrubbed(), "every bounce frame is zero after release");
    assert!(
        cache_clean_count() >= before + 8,
        "the arch cache-clean hook runs on every bounce release"
    );
}

#[test]
fn legacy_session_refuses_an_aead_version_and_frames_before_negotiation() {
    let mut session = LegacySession::new(8192);
    let mut vfs = SimpleVfs::new();
    let aead = frame(wire::TVERSION, NOTAG, &rversion_body(8192, b"9P2000.aead"));
    let reply = session.handle_frame(&aead, &mut vfs).expect("a refusal is still framed");
    assert_eq!(reply[4], wire::RERROR, "the gateway refuses the sealed dialect");

    let read = request(wire::TREAD, 1, &Msg::Tread { fid: 1, offset: 0, count: 1 });
    let reply = session.handle_frame(&read, &mut vfs).expect("a refusal is still framed");
    assert_eq!(reply[4], wire::RERROR, "no operation runs before Tversion");
}

#[test]
fn bounce_frame_zeroizes_and_calls_the_cache_hook_on_release() {
    static HOOKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    fn hook(_addr: usize, _len: usize) {
        HOOKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    set_cache_clean_hook(hook);
    let before = HOOKS.load(core::sync::atomic::Ordering::Relaxed);

    let mut bounce = BounceFrame::new(64);
    bounce.load(&[0xAA; 64]);
    assert!(!bounce.is_scrubbed());
    bounce.scrub();
    assert!(bounce.is_scrubbed(), "zeroize covers the whole frame");
    assert_eq!(bounce.scrubs(), 1);
    assert!(
        HOOKS.load(core::sync::atomic::Ordering::Relaxed) >= before + 1,
        "the registered arch hook runs on release"
    );
}

fn untrusted() -> Chan {
    let mut c = Chan::new(DEV_PIPE, Qid { path: 7, vers: 0, typ: QTDIR }, 0);
    mark_untrusted(&mut c);
    c
}

fn legacy_refusal(err: &str) -> bool {
    err.contains("RFNOLEGACY") || err.contains("permission denied")
}

fn allow() -> bool {
    false
}

fn deny() -> bool {
    true
}

#[test]
fn untrusted_wire_survives_dup_and_clone_and_is_refused_under_no_legacy() {
    let c = untrusted();
    assert!(c.untrusted_wire, "the gateway marks the chan");
    assert!(c.dup().untrusted_wire, "dup keeps the mark");
    assert!(c.op_clone().untrusted_wire, "op_clone keeps the mark");

    namec::set_no_legacy_hook(deny);
    let walk_err = match namec::walk_one(&c, b"x") {
        Ok(_) => panic!("walk must refuse an untrusted chan"),
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    assert!(legacy_refusal(&walk_err), "walk says why: {walk_err}");
    let open_err = match namec::open_chan(&c, OREAD) {
        Ok(_) => panic!("open must refuse an untrusted chan"),
        Err(err) => err.to_string(),
    };
    assert!(legacy_refusal(&open_err), "open says why: {open_err}");

    let mut pg = Pgrp::new();
    let target = Chan::new(DEV_PIPE, Qid { path: 7, vers: 0, typ: QTDIR }, 0);
    let bind_err = match pg.bind(c.dup(), &target, 0) {
        Ok(_) => panic!("bind must refuse an untrusted source"),
        Err(err) => err.to_string(),
    };
    assert!(legacy_refusal(&bind_err), "bind says why: {bind_err}");

    // The flag alone is inert: with the process's bit clear the gate lets
    // the chan through to the device (which refuses a pipe walk for its
    // own reason, not ours).
    namec::set_no_legacy_hook(allow);
    let pipe_err = match namec::walk_one(&c, b"x") {
        Ok(_) => panic!("a pipe still cannot be walked"),
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    assert!(!legacy_refusal(&pipe_err), "the gate is off: {pipe_err}");
}

#[test]
fn ssl_and_network_conversations_are_legacy_mounts_and_a_pipe_is_not() {
    use port::dat::{DEV_IP, DEV_SSL};
    use port::legacy_9p::{legacy_mount_fd, mount_gate};
    let q = Qid { path: 1, vers: 0, typ: 0 };
    let ssl = Chan::new(DEV_SSL, q, 2);
    let tcp = Chan::new(DEV_IP, q, 2);
    let pipe = Chan::new(DEV_PIPE, q, 2);
    assert!(legacy_mount_fd(&ssl), "#D ssl is keyed outside the domain");
    assert!(legacy_mount_fd(&tcp), "a network conversation is cleartext");
    assert!(!legacy_mount_fd(&pipe), "a local server's or cpusrv's pipe");
    assert!(legacy_mount_fd(&untrusted()), "a marked chan stays legacy");
    assert_eq!(mount_gate(&ssl, false, false), Ok(true), "unflagged: mounted and marked");
    assert_eq!(mount_gate(&pipe, true, false), Ok(false), "flagged: a pipe mounts unmarked");
    let refusal = mount_gate(&ssl, true, false).expect_err("flagged: an ssl mount is refused");
    assert!(refusal.contains("permission denied") && refusal.contains("RFNOLEGACY"), "{refusal}");
    assert!(mount_gate(&tcp, true, false).is_err() && mount_gate(&untrusted(), true, false).is_err());
}

#[test]
fn a_sealed_mount_is_neither_marked_nor_refused_whatever_its_transport() {
    use port::dat::{DEV_IP, DEV_SSL};
    use port::legacy_9p::mount_gate;
    let q = Qid { path: 1, vers: 0, typ: 0 };
    for c in [Chan::new(DEV_IP, q, 2), Chan::new(DEV_SSL, q, 2), Chan::new(DEV_PIPE, q, 2)] {
        assert_eq!(mount_gate(&c, false, true), Ok(false), "an aead mount is not marked");
        assert_eq!(mount_gate(&c, true, true), Ok(false), "nor refused to a flagged caller");
    }
    assert_eq!(mount_gate(&untrusted(), true, true), Ok(false), "sealing over a marked fd seals it");
}

#[test]
fn an_fd_group_holding_a_legacy_chan_is_seen_by_the_rfork_check() {
    let mut group: port::fdgrp::FdGroup<8> = port::fdgrp::FdGroup::new();
    assert!(!group.any_untrusted());
    let _ = group.store(3, untrusted());
    assert!(group.any_untrusted(), "rfork and rfork_self(RFNOLEGACY) see the legacy fd");
}
