//! The extended-semantics pins (DIST-01, DIST-02, DIST-05): prefix-atomic
//! `Tcompound`, credit-controlled `Tstream`/`Rstream`, and `Treclaim`'s
//! grace-window sweep (plan 06-09).

use crypto::key::Key;
use port::callback::CallbackKind;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use crypto::lane::MeshLane;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{FID_CURRENT, NOTAG};
use port::devmnt::{
    ClientBootstrapDriver, Dialect, FactotumRpcChan, Mnt, MntAuthError, Negotiated,
    poll_sessions, register_idle_mnt,
};
use ds::tpht::store::BoxedStore;
use port::devmnt::MntIo;
use port::exportfs::SessionControl;
use port::lease::{
    set_lease_wait_hook, LeaseBroker, LeaseError, LeaseHub, LeaseTable, LeaseWait,
};
use port::mcslock::{Lock, LockNode};
use port::exportfs::{
    COMPOUND_EINVAL, COMPOUND_OK, DialectDecision, ExportSession, ServerBootstrapDriver, SimpleVfs,
};

const SECRET: [u8; 32] = [0x55; 32];

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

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

fn plain_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut MockFactotum,
    mut client: ClientBootstrapDriver,
) -> (ExportSession, Session) {
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, factotum)
        .expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => assert_eq!(negotiated_msize, 8192),
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);

    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, factotum).expect("Rauth");
    client.absorb(&rauth);

    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, factotum).expect("Rwrite");
    client.absorb(&rwrite);

    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("the final Tread finishes the session");
    let secret = factotum_secret(factotum);
    let client_session = client.finish(secret);
    (session, client_session)
}

fn factotum_secret(factotum: &mut MockFactotum) -> Key {
    factotum.session_secret().expect("the factotum secret")
}

fn one_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    let mut factotum = MockFactotum;
    let mut packet = client
        .seal(typ, tag, [0u8; 8], &Exts::default(), &body(message), 0)
        .expect("the client seals");
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles");
    let mut reply = replies.into_iter().next().expect("the server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("the reply frames"), 0)
        .expect("the client opens the reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("the reply decodes")
}

fn attach(client: &mut Session, server: &mut ExportSession, vfs: &mut SimpleVfs) {
    let attach = Msg::Tattach {
        fid: 1,
        afid: 0,
        uname: b"glenda".to_vec(),
        aname: Vec::new(),
    };
    let reply = one_rpc(client, server, vfs, wire::TATTACH, 1, &attach);
    assert!(matches!(reply, Msg::Rattach { .. }));
}

fn decode_results(stream: &[u8]) -> Vec<Msg> {
    let mut out = Vec::new();
    let mut rest = stream;
    while !rest.is_empty() {
        assert!(rest.len() >= 7, "a compound result carries a header");
        let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        assert!(size >= 7 && size <= rest.len(), "a result frame is bounded");
        let typ = rest[4];
        let body = &rest[7..size];
        out.push(msg::decode_body(typ, body).expect("a result frame decodes"));
        rest = &rest[size..];
    }
    out
}

fn compound(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    ops: &[(u16, Msg)],
) -> (u16, u16, Vec<Msg>) {
    let (completed, status, results, _) =
        compound_ext(client, server, vfs, ops, &Exts::default());
    (completed, status, results)
}

struct CompoundExts {
    qid_volatility: Option<port::chan::tlv::QidVolatility>,
}

fn compound_ext(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    ops: &[(u16, Msg)],
    request_exts: &Exts,
) -> (u16, u16, Vec<Msg>, CompoundExts) {
    let mut op_stream = Vec::new();
    for (tag, op) in ops {
        op_stream.extend_from_slice(&frame(msg::opcode(op), *tag, &body(op)));
    }
    let mut factotum = MockFactotum;
    let request = Msg::Tcompound { num_ops: ops.len() as u16, op_stream };
    let mut packet = client
        .seal_lane(
            MeshLane::Metadata,
            wire::TCOMPOUND,
            20,
            [0u8; 8],
            request_exts,
            &body(&request),
            0,
        )
        .expect("the client seals Tcompound");
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles Tcompound");
    let mut reply = replies.into_iter().next().expect("one Rcompound");
    let verified = client
        .open_lane(
            MeshLane::Metadata,
            Unverified::new(&mut reply, 8192).expect("the compound reply frames"),
            0,
            true,
        )
        .expect("the client opens Rcompound");
    let parsed_exts = tlv::parse(verified.header().ext_mask, verified.tlvs())
        .expect("reply extensions parse");
    let reply_exts = CompoundExts { qid_volatility: parsed_exts.qid_volatility };
    let Msg::Rcompound { num_completed, status, result_stream } =
        msg::decode_body(verified.header().typ, verified.body()).expect("Rcompound decodes")
    else {
        panic!("expected Rcompound");
    };
    (num_completed, status, decode_results(&result_stream), reply_exts)
}

#[test]
fn stream_reopen_adopts_persisted_server_cursor_and_credit() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    let qid = vfs.add_file(b"hello", b"hello");
    let handle = stream_handle(qid);
    let (reply, credit) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        77,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 0, .. }), "open: {reply:?}");
    assert!(credit > 0);
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        77,
        msg::STREAM_OPEN_WRITE | msg::STREAM_DATA,
        0,
        5,
        b"hello".to_vec(),
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 5, .. }), "write: {reply:?}");
    // Reopen asking for a stale offset: the server returns its persisted
    // cursor/credit without resetting stream state.
    let (reply, credit) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        77,
        msg::STREAM_OPEN_WRITE,
        2,
        0,
        Vec::new(),
    );
    match reply {
        Msg::Rstream { chunk_seq, data, .. } => {
            assert_eq!(chunk_seq, 5, "server cursor is authoritative");
            assert!(data.is_empty());
        }
        other => panic!("reopen: {other:?}"),
    }
    assert!(credit > 0);
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        77,
        msg::STREAM_OPEN_WRITE | msg::STREAM_DATA,
        5,
        1,
        b"!".to_vec(),
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 6, .. }), "suffix write: {reply:?}");
    assert_eq!(vfs.content_of(qid.path).unwrap(), b"hello!");
}

#[test]
fn compound_walk_open_read_clunk_uses_current_fid() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client_session, &mut server_session, &mut vfs);

    let ops = vec![
        (10, Msg::Twalk { fid: 1, newfid: FID_CURRENT, wname: vec![b"hello".to_vec()] }),
        (11, Msg::Topen { fid: FID_CURRENT, mode: 0 }),
        (12, Msg::Tread { fid: FID_CURRENT, offset: 0, count: 5 }),
        (13, Msg::Tclunk { fid: FID_CURRENT }),
    ];
    let (completed, status, results) =
        compound(&mut client_session, &mut server_session, &mut vfs, &ops);
    assert_eq!(completed, 4);
    assert_eq!(status, COMPOUND_OK);
    assert_eq!(results.len(), 4);
    assert!(matches!(results[0], Msg::Rwalk { .. }));
    assert!(matches!(results[1], Msg::Ropen { .. }));
    assert!(matches!(&results[2], Msg::Rread { data } if data == b"hello"));
    assert!(matches!(results[3], Msg::Rclunk));
}

#[test]
fn compound_outer_obinary_reaches_inner_open_and_volatility_survives_clunk() {
    use port::fid::VolatilityClass;
    use port::ras::OpenFormat;
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    let raw_qid = vfs.add_file(b"raw", &[0x00, 0x01]);
    vfs.set_volatility(raw_qid.path, VolatilityClass::Volatile);
    attach(&mut client_session, &mut server_session, &mut vfs);

    let ops = vec![
        (10, Msg::Twalk { fid: 1, newfid: FID_CURRENT, wname: vec![b"raw".to_vec()] }),
        (11, Msg::Topen { fid: FID_CURRENT, mode: 0 }),
        (12, Msg::Tread { fid: FID_CURRENT, offset: 0, count: 2 }),
        (13, Msg::Tclunk { fid: FID_CURRENT }),
    ];
    let obinary = Exts { obinary: true, ..Exts::default() };
    let (completed, status, results, reply_exts) =
        compound_ext(&mut client_session, &mut server_session, &mut vfs, &ops, &obinary);
    assert_eq!((completed, status), (4, COMPOUND_OK));
    assert_eq!(results.len(), 4);
    assert!(matches!(&results[2], Msg::Rread { data } if data == &[0x00, 0x01]));
    assert_eq!(vfs.open_format_of(raw_qid.path), Some(OpenFormat::BINARY_V1));
    let volatility = reply_exts.qid_volatility.expect("trailing clunk keeps volatility");
    assert_eq!(volatility.class, 0x80);
    assert_eq!(volatility.granted_mode, 0);

    let (completed, status, _, _) = compound_ext(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        &ops,
        &Exts::default(),
    );
    assert_eq!((completed, status), (4, COMPOUND_OK));
    assert_eq!(vfs.open_format_of(raw_qid.path), Some(OpenFormat::Ascii));
}

#[test]
fn compound_stops_on_first_error_and_reports_completed_prefix() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client_session, &mut server_session, &mut vfs);

    let ops = vec![
        (10, Msg::Twalk { fid: 1, newfid: FID_CURRENT, wname: vec![b"hello".to_vec()] }),
        (11, Msg::Twalk { fid: FID_CURRENT, newfid: FID_CURRENT, wname: vec![b"missing".to_vec()] }),
        (12, Msg::Topen { fid: FID_CURRENT, mode: 0 }),
    ];
    let (completed, status, results) =
        compound(&mut client_session, &mut server_session, &mut vfs, &ops);
    assert_eq!(completed, 1);
    assert_ne!(status, COMPOUND_OK);
    assert_eq!(results.len(), 1);
    assert!(matches!(results[0], Msg::Rwalk { .. }));
}

#[test]
fn compound_rejects_two_mutators_before_any_side_effect() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client_session, &mut server_session, &mut vfs);

    let ops = vec![
        (10, Msg::Twalk { fid: 1, newfid: FID_CURRENT, wname: vec![b"hello".to_vec()] }),
        (11, Msg::Topen { fid: FID_CURRENT, mode: 0 }),
        (12, Msg::Twrite { fid: FID_CURRENT, offset: 0, data: b"xxxxx".to_vec() }),
    ];
    let (completed, status, results) =
        compound(&mut client_session, &mut server_session, &mut vfs, &ops);
    assert_eq!(completed, 0);
    assert_eq!(status, COMPOUND_EINVAL);
    assert!(results.is_empty());
    let walk = one_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        wire::TWALK,
        30,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"hello".to_vec()] },
    );
    assert!(matches!(walk, Msg::Rwalk { .. }), "the root fid survived the rejected script");
}

fn stream_handle(qid: port::dat::Qid) -> [u8; 8] {
    let mut handle = [0u8; 8];
    handle.copy_from_slice(&qid.path.to_le_bytes());
    handle
}

fn stream_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    handle: [u8; 8],
    stream_id: u32,
    flags: u16,
    offset: u64,
    count: u32,
    data: Vec<u8>,
) -> (Msg, u32) {
    let mut factotum = MockFactotum;
    let request = Msg::Tstream { fid_handle: handle, stream_id, flags, offset, count, data };
    let mut packet = client
        .seal_lane(
            crypto::lane::MeshLane::BulkPage,
            wire::TSTREAM,
            7,
            [0u8; 8],
            &Exts::default(),
            &body(&request),
            0,
        )
        .expect("the client seals Tstream");
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles Tstream");
    let mut reply = replies.into_iter().next().expect("one stream reply");
    let verified = client
        .open_lane(
            crypto::lane::MeshLane::BulkPage,
            Unverified::new(&mut reply, 8192).expect("the stream reply frames"),
            0,
            true,
        )
        .expect("the client opens the stream reply");
    let exts = port::chan::tlv::parse(verified.header().ext_mask, verified.tlvs())
        .expect("the stream reply's TLVs");
    let credit = exts.stream_prio.map_or(0, |p| p & 0x3fff_ffff);
    let message = msg::decode_body(verified.header().typ, verified.body()).expect("the reply decodes");
    (message, credit)
}

#[test]
fn stream_read_write_respects_credit_and_resumes_at_4k() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    let mut bytes = vec![0u8; 8192];
    bytes[0..5].copy_from_slice(b"hello");
    bytes[4096..4101].copy_from_slice(b"world");
    let file = vfs.add_file(b"bulk", &bytes);
    let handle = stream_handle(file);

    let (reply, credit) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        7,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert!(credit > 0, "the open grants a credit window");

    let (reply, after_read) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        7,
        msg::STREAM_OPEN_READ | msg::STREAM_DATA,
        0,
        5,
        Vec::new(),
    );
    assert!(matches!(&reply, Msg::Rstream { data, .. } if data == b"hello"));
    assert!(after_read < credit, "a read consumes credit");

    let (open_reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        8,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
    );
    assert!(matches!(open_reply, Msg::Rstream { .. }));
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        8,
        msg::STREAM_OPEN_WRITE | msg::STREAM_DATA,
        0,
        5,
        b"HELLO".to_vec(),
    );
    assert!(matches!(reply, Msg::Rstream { data, .. } if data.is_empty()));

    let (open_reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        9,
        msg::STREAM_OPEN_READ,
        4096,
        0,
        Vec::new(),
    );
    assert!(matches!(open_reply, Msg::Rstream { .. }));
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        9,
        msg::STREAM_OPEN_READ | msg::STREAM_DATA,
        4096,
        5,
        Vec::new(),
    );
    assert!(matches!(&reply, Msg::Rstream { data, .. } if data == b"world"));
}

#[test]
fn stream_refuses_over_credit_and_replenishes_on_empty_credit() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"bulk", &[0u8; 8192]);
    let handle = stream_handle(file);

    let (_, credit) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        11,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
    );
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        11,
        msg::STREAM_OPEN_READ | msg::STREAM_DATA,
        0,
        credit + 1,
        Vec::new(),
    );
    assert!(matches!(&reply, Msg::Rerror { ename } if ename == b"stream credit exceeded"));

    let (_, replenished) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        11,
        msg::STREAM_CREDIT,
        0,
        4096,
        Vec::new(),
    );
    assert!(replenished >= 4096, "an empty credit update replenishes the window");
    let (reply, _) = stream_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        handle,
        11,
        msg::STREAM_OPEN_READ | msg::STREAM_DATA,
        0,
        5,
        Vec::new(),
    );
    assert!(matches!(reply, Msg::Rstream { .. }));
}

#[test]
fn stream_param_block_is_the_pinned_20_bytes() {
    let block = port::exportfs::StreamParamBlock {
        stream_id: 0x0a0b_0c0d,
        offset: 0x1122_3344_5566_7788,
        count: 0x0102_0304,
        flags: 0x0102,
        reserved: 0,
    };
    let bytes = block.to_bytes();
    assert_eq!(bytes.len(), port::exportfs::STREAM_PARAM_LEN);
    assert_eq!(port::exportfs::StreamParamBlock::from_bytes(&bytes), block);
}

#[test]
fn lane_scheduler_is_o1_priority_with_bulk_starvation_bound() {
    use crypto::lane::MeshLane;
    use port::chan::transport::LaneScheduler;

    let mut s = LaneScheduler::new();
    s.mark(MeshLane::BulkPage);
    s.mark(MeshLane::Metadata);
    s.mark(MeshLane::Control);
    assert_eq!(s.next(), Some(MeshLane::Control));
    assert_eq!(s.next(), Some(MeshLane::Metadata));
    assert_eq!(s.next(), Some(MeshLane::BulkPage));
    assert_eq!(s.next(), None);

    let mut s = LaneScheduler::new();
    for _ in 0..2 {
        s.mark(MeshLane::Control);
        s.mark(MeshLane::BulkPage);
        assert_eq!(s.next(), Some(MeshLane::Control));
        assert_eq!(s.next(), Some(MeshLane::BulkPage));
    }
    s.mark(MeshLane::Control);
    s.mark(MeshLane::Metadata);
    s.mark(MeshLane::BulkPage);
    assert_eq!(s.next(), Some(MeshLane::Control));
    assert_eq!(s.next(), Some(MeshLane::Metadata));
    s.mark(MeshLane::Control);
    assert_eq!(s.next(), Some(MeshLane::BulkPage), "bulk wins after two rounds");
}

fn fid_entry(fid_key: u32, qid_path: u64, qid_type: u8) -> port::fid::FidEntry {
    port::fid::FidEntry {
        fid_key,
        client_id: 0,
        qid_path,
        offset: 0,
        qid_vers: 0,
        iounit: 0,
        lease_gen: 0,
        ring_slot: 0,
        dev_handler: 0,
        epoch: 0,
        qid_type,
        open_mode: 0,
        flags: 0,
        volatility: 0,
        _reserved: [0u8; 7],
    }
}

#[test]
fn reclaim_restores_survivors_and_sweeps_unreclaimed() {
    let table = port::fid::FidTable::synthetic(Key::from_bytes([9u8; 32]), 1);
    let h1 = table.alloc(1, fid_entry(1, 10, 0)).expect("h1");
    let h2 = table.alloc(1, fid_entry(2, 11, 0)).expect("h2");
    table.set_epoch(2);

    let token = table.reclaim_token(&h1);
    let fresh = table.reclaim(1, &h1, 2, &token).expect("h1 reclaims");
    assert_eq!(fresh.epoch, 2);
    assert!(table.resolve(1, &fresh).is_ok());
    assert!(
        table.reclaim(1, &h2, 2, &token).is_err(),
        "h1's token does not authenticate h2"
    );

    let before = table.bitmap_lens(fresh.shard_id).expect("shard");
    assert_eq!(before, (2, 1), "both slots live, one reclaimed");
    let swept = table.sweep_unreclaimed();
    assert!(
        swept.contains(&(h2.shard_id, h2.slot_idx)),
        "the unclaimed handle is swept"
    );
    assert!(table.resolve(1, &fresh).is_ok(), "the survivor keeps its payload");
    assert!(table.resolve(1, &h2).is_err(), "the swept handle is gone");
    let after = table.bitmap_lens(fresh.shard_id).expect("shard");
    assert_eq!(after, (1, 0), "the survivor is the only active slot");

    let window = port::exportfs::ReclaimWindow::new(1000, 30_000);
    assert!(window.is_open(30_999));
    assert!(!window.is_open(31_000));
    assert_eq!(
        port::exportfs::ReclaimWindow::default_at(0).deadline_ms(),
        port::exportfs::DEFAULT_RECLAIM_GRACE_MS
    );
}


#[derive(Default)]
struct FakeLease {
    reads: AtomicUsize,
    writes: AtomicUsize,
    releases: AtomicUsize,
    acks: AtomicUsize,
    fenced: AtomicBool,
}

impl LeaseBroker for FakeLease {
    fn acquire_read(&self, _qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(3)
    }
    fn request_write(&self, qid: u64, writer: u32, now: u64) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(Some(LeaseWait { qid_path: qid, writer, lease_gen: 2, deadline_ms: now + 5_000 }))
    }
    fn wait(&self, _wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(2)
    }
    fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
        self.acks.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }
    fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
        self.releases.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn is_client_fenced(&self, _client: u32) -> bool {
        self.fenced.load(Ordering::Relaxed)
    }
    fn register(&self, _client: u32, _control: std::sync::Arc<dyn port::lease::LeaseControl>) {}
    fn deregister(&self, _client: u32) {}
}

#[test]
fn export_session_drives_the_lease_broker_and_refuses_fenced_clients() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"bulk", b"hello");
    let lease = Arc::new(FakeLease::default());
    server_session.set_lease(lease.clone(), 7, || 0);
    attach(&mut client_session, &mut server_session, &mut vfs);

    let walk = Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"bulk".to_vec()] };
    assert!(matches!(one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TWALK, 5, &walk), Msg::Rwalk { .. }));
    let open = Msg::Topen { fid: 2, mode: 0 };
    assert!(matches!(one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TOPEN, 6, &open), Msg::Ropen { .. }));
    assert_eq!(lease.reads.load(Ordering::Relaxed), 1, "a read open joins the lease");

    let clunk = Msg::Tclunk { fid: 2 };
    assert!(matches!(one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TCLUNK, 7, &clunk), Msg::Rclunk));
    assert_eq!(lease.releases.load(Ordering::Relaxed), 1, "a clunk releases the lease");

    let walk = Msg::Twalk { fid: 1, newfid: 3, wname: vec![b"bulk".to_vec()] };
    assert!(matches!(one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TWALK, 8, &walk), Msg::Rwalk { .. }));
    let open = Msg::Topen { fid: 3, mode: 1 };
    assert!(matches!(one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TOPEN, 9, &open), Msg::Ropen { .. }));
    assert_eq!(lease.writes.load(Ordering::Relaxed), 1, "a write open asks the broker");

    lease.fenced.store(true, Ordering::Relaxed);
    let stat = Msg::Tstat { fid: 1 };
    let reply = one_rpc(&mut client_session, &mut server_session, &mut vfs, wire::TSTAT, 10, &stat);
    assert!(matches!(reply, Msg::Rerror { ename } if ename == b"client fenced"));
}


fn test_now() -> u64 {
    0
}

fn lease_wait_tick() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

struct CaptureIo(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

impl MntIo for CaptureIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        self.0.lock().unwrap().push(buf.to_vec());
        Ok(buf.len() as u64)
    }
    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Ok(0)
    }
}

fn one_rpc_locked(
    client: &mut Session,
    server: &std::sync::Arc<Lock<ExportSession>>,
    vfs: &mut SimpleVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    let node = LockNode::new();
    let mut server = server.lock(&node);
    one_rpc(client, &mut server, vfs, typ, tag, message)
}

fn send_ack_locked(
    client: &mut Session,
    server: &std::sync::Arc<Lock<ExportSession>>,
    vfs: &mut SimpleVfs,
    tag: u16,
    ack: &Msg,
) {
    let mut factotum = MockFactotum;
    let mut packet = client
        .seal(wire::RLEASE_ACK, tag, [0u8; 8], &Exts::default(), &body(ack), 0)
        .expect("the client seals the ack");
    let node = LockNode::new();
    let mut server = server.lock(&node);
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles the ack");
    assert!(replies.is_empty(), "an ack has no reply");
}

#[test]
fn live_writer_revoke_blocks_the_other_session_and_its_ack_grants_the_lease() {
    set_lease_wait_hook(lease_wait_tick);
    let mut server1 = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum1 = MockFactotum;
    let client1 = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut session1, mut plain_client1) =
        plain_exchange(&mut server1, &mut factotum1, client1);
    let mut server2 = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum2 = MockFactotum;
    let client2 = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut session2, mut plain_client2) =
        plain_exchange(&mut server2, &mut factotum2, client2);

    let hub = std::sync::Arc::new(LeaseHub::new(
        LeaseTable::<BoxedStore<8>>::new(64).expect("the shared lease table"),
    ));
    session1.set_lease(hub.clone(), 1, test_now);
    session2.set_lease(hub.clone(), 2, test_now);

    let mut vfs1 = SimpleVfs::new();
    vfs1.add_file(b"bulk", b"hello");
    let mut vfs2 = SimpleVfs::new();
    vfs2.add_file(b"bulk", b"hello");
    attach(&mut plain_client1, &mut session1, &mut vfs1);
    attach(&mut plain_client2, &mut session2, &mut vfs2);
    let walk = Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"bulk".to_vec()] };
    assert!(matches!(one_rpc(&mut plain_client1, &mut session1, &mut vfs1, wire::TWALK, 5, &walk), Msg::Rwalk { .. }));
    assert!(matches!(one_rpc(&mut plain_client2, &mut session2, &mut vfs2, wire::TWALK, 5, &walk), Msg::Rwalk { .. }));
    let read = Msg::Topen { fid: 2, mode: 0 };
    assert!(matches!(one_rpc(&mut plain_client2, &mut session2, &mut vfs2, wire::TOPEN, 6, &read), Msg::Ropen { .. }));

    let session1 = std::sync::Arc::new(Lock::new("test-server-1", session1));
    let session2 = std::sync::Arc::new(Lock::new("test-server-2", session2));
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let control = std::sync::Arc::new(SessionControl::new(
        std::sync::Arc::clone(&session2),
        std::sync::Arc::new(Lock::new(
            "test-capture",
            Box::new(CaptureIo(std::sync::Arc::clone(&captured))) as Box<dyn MntIo + Send>,
        )),
        test_now,
    ));
    hub.register(2, control);

    let writer_server = std::sync::Arc::clone(&session1);
    let write = Msg::Topen { fid: 2, mode: 1 };
    let writer = std::thread::spawn(move || {
        let mut vfs = vfs1;
        let msg = one_rpc_locked(&mut plain_client1, &writer_server, &mut vfs, wire::TOPEN, 6, &write);
        msg
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while captured.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the revoke never reached the reader");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let mut packet = captured.lock().unwrap().remove(0);
    let verified = plain_client2
        .open_lane(
            MeshLane::Control,
            Unverified::new(&mut packet, 8192).expect("the revoke frames"),
            0,
            true,
        )
        .expect("the reader opens the revoke");
    let tag = verified.header().tag;
    let Msg::TleaseRevoke { qid_path, lease_gen, .. } =
        msg::decode_body(verified.header().typ, verified.body()).expect("the revoke decodes")
    else {
        panic!("expected Tlease_revoke");
    };
    assert_eq!(qid_path, 2);
    assert!((0x8000..=0xFFFE).contains(&tag), "a server callback tag");
    send_ack_locked(
        &mut plain_client2,
        &session2,
        &mut vfs2,
        tag,
        &Msg::RleaseAck { qid_path, lease_gen, client_status: 0 },
    );

    let reply = writer.join().expect("the writer returns");
    assert!(matches!(reply, Msg::Ropen { .. }), "the writer's open completes after the ack");
    assert_eq!(
        hub.table().record(2).expect("the lease").state(),
        port::lease::LeaseState::Exclusive,
        "the writer owns the lease"
    );
}

#[test]
fn ordered_control_queue_preserves_seal_and_write_order() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (server_session, mut client_session) =
        plain_exchange(&mut server, &mut factotum, client);
    let server_session = Arc::new(Lock::new("ordered-control-session", server_session));
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let control = Arc::new(SessionControl::new(
        Arc::clone(&server_session),
        Arc::new(Lock::new(
            "ordered-control-io",
            Box::new(CaptureIo(Arc::clone(&captured))) as Box<dyn MntIo + Send>,
        )),
        test_now,
    ));
    const PRODUCERS: usize = 2;
    const EACH: usize = 16;
    let mut threads = Vec::new();
    for producer in 0..PRODUCERS {
        let control = Arc::clone(&control);
        threads.push(std::thread::spawn(move || {
            for i in 0..EACH {
                let tag = 0x8000u16 + (i * PRODUCERS + producer) as u16;
                let revoke = Msg::TleaseRevoke {
                    qid_path: 7,
                    lease_gen: 1,
                    target_mode: 2,
                    num_blocks: 1,
                    block_ranges: vec![0, 0, 0, 0, 1, 0, 0, 0],
                };
                control
                    .send_callback(CallbackKind::LeaseRevoke, tag, &revoke)
                    .expect("concurrent callback send");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("producer thread");
    }
    let frames = captured.lock().unwrap().clone();
    assert_eq!(frames.len(), PRODUCERS * EACH, "every producer wrote once");
    let mut tags = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let header = wire::Header::decode(frame[..28].try_into().unwrap());
        assert_eq!(
            header.seq, index as u64,
            "Control seal sequence and write order cannot invert"
        );
        tags.push(header.tag);
        let mut owned = frame.clone();
        let verified = client_session
            .open_lane(
                MeshLane::Control,
                Unverified::new(&mut owned, 8192).expect("captured Control frame frames"),
                0,
                true,
            )
            .expect("captured frames open in write order");
        assert_eq!(verified.header().tag, header.tag);
        assert!(matches!(
            msg::decode_body(verified.header().typ, verified.body()).expect("revoke body"),
            Msg::TleaseRevoke { .. }
        ));
    }
    tags.sort_unstable();
    let expected: Vec<u16> = (0..(PRODUCERS * EACH) as u16).map(|i| 0x8000 + i).collect();
    assert_eq!(tags, expected, "every producer's tag reached the wire");
    let node = LockNode::new();
    assert_eq!(
        server_session.lock(&node).pending_callbacks_len(),
        PRODUCERS * EACH,
        "each sent callback is recorded for acknowledgement validation"
    );
}

#[test]
fn export_session_validates_rlease_ack_and_ignores_duplicate_or_unknown() {
    let mut server = ServerBootstrapDriver::new(0, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut session, mut client_session) = plain_exchange(&mut server, &mut factotum, client);
    let lease = Arc::new(FakeLease::default());
    session.set_lease(lease.clone(), 7, test_now);
    let mut vfs = SimpleVfs::new();

    let revoke = |qid_path, lease_gen| Msg::TleaseRevoke {
        qid_path,
        lease_gen,
        target_mode: 2,
        num_blocks: 1,
        block_ranges: vec![0, 0, 0, 0, 1, 0, 0, 0],
    };
    let mut send_ack = |session: &mut ExportSession,
                        client: &mut Session,
                        tag: u16,
                        qid_path: u64,
                        lease_gen: u64,
                        status: u8| {
        let mut factotum = MockFactotum;
        let packet = client
            .seal(
                wire::RLEASE_ACK,
                tag,
                [0u8; 8],
                &Exts::default(),
                &body(&Msg::RleaseAck { qid_path, lease_gen, client_status: status }),
                0,
            )
            .expect("client seals Rlease_ack");
        let mut packet = packet;
        let replies = session
            .handle_packet(&mut packet, &mut vfs, 0, &mut factotum)
            .expect("server handles Rlease_ack");
        assert!(replies.is_empty(), "an acknowledgement produces no reply");
    };

    let tag = 0x8123u16;
    session
        .seal_callback_kind(CallbackKind::LeaseRevoke, tag, &revoke(9, 4), 0)
        .expect("lease revoke callback seals");
    assert_eq!(session.pending_callbacks_len(), 1);
    send_ack(&mut session, &mut client_session, tag, 9, 4, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 1, "a matching ack grants");
    assert_eq!(session.pending_callbacks_len(), 0);
    send_ack(&mut session, &mut client_session, tag, 9, 4, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 1, "a duplicate ack is ignored");
    send_ack(&mut session, &mut client_session, 0x8124, 9, 4, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 1, "an unknown tag is ignored");

    let tag2 = 0x8125u16;
    session
        .seal_callback_kind(CallbackKind::LeaseRevoke, tag2, &revoke(10, 5), 0)
        .expect("second lease revoke callback seals");
    send_ack(&mut session, &mut client_session, tag2, 11, 5, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 1, "a wrong qid does not grant");
    send_ack(&mut session, &mut client_session, tag2, 10, 6, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 1, "a wrong generation does not grant");
    assert_eq!(session.pending_callbacks_len(), 1, "the pending entry survives mismatches");
    send_ack(&mut session, &mut client_session, tag2, 10, 5, 0);
    assert_eq!(lease.acks.load(Ordering::Relaxed), 2, "the matching ack grants");
    assert_eq!(session.pending_callbacks_len(), 0);
}

fn semantic_ext_frame(typ: u8, tag: u16, exts: &Exts, body: &[u8]) -> Vec<u8> {
    let mut tlvs = Vec::new();
    tlv::encode(exts, &mut tlvs);
    let size = 28 + tlvs.len() + body.len();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.push(if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD });
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&exts.mask().to_le_bytes());
    out.extend_from_slice(&(tlvs.len() as u16).to_le_bytes());
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(body);
    out
}

#[derive(Default)]
struct IdleState {
    outq: VecDeque<u8>,
    extended: bool,
    acks: Vec<(u16, u64, u64, u8)>,
    reads: usize,
    callbacks_on_read: usize,
}

struct IdleIo(Arc<std::sync::Mutex<IdleState>>);

impl IdleIo {
    fn push_revoke(state: &mut IdleState, tag: u16, qid_path: u64, lease_gen: u64) {
        let revoke = Msg::TleaseRevoke {
            qid_path,
            lease_gen,
            target_mode: 2,
            num_blocks: 1,
            block_ranges: vec![0, 0, 0, 0, 1, 0, 0, 0],
        };
        let frame = semantic_ext_frame(
            wire::TLEASE_REVOKE,
            tag,
            &Exts::default(),
            &body(&revoke),
        );
        state.outq.extend(frame);
    }
}

impl MntIo for IdleIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !state.extended {
            let typ = buf[4];
            let tag = u16::from_le_bytes([buf[5], buf[6]]);
            assert_eq!(typ, wire::TVERSION, "classic negotiation starts with Tversion");
            let Msg::Tversion { msize, version, .. } =
                msg::decode_body(typ, &buf[7..]).expect("Tversion decodes")
            else {
                panic!("expected Tversion");
            };
            assert_eq!(version, port::devmnt::VERSION_AEAD_LOCAL);
            state.extended = true;
            let mut reply_body = Vec::new();
            msg::encode_body(
                &Msg::Rversion {
                    msize: msize.min(8192),
                    version: port::devmnt::VERSION_AEAD_LOCAL.to_vec(),
                    epoch: None,
                    feature_mask: None,
                },
                &mut reply_body,
            )
            .unwrap();
            let mut reply = Vec::new();
            reply.extend_from_slice(&((7 + reply_body.len()) as u32).to_le_bytes());
            reply.push(wire::RVERSION);
            reply.extend_from_slice(&tag.to_le_bytes());
            reply.extend_from_slice(&reply_body);
            state.outq.extend(reply);
            return Ok(buf.len() as u64);
        }
        let header = wire::Header::decode(buf[..28].try_into().expect("extended header"));
        let body = &buf[28..header.size as usize];
        match header.typ {
            wire::TREAD => {
                state.reads += 1;
                if state.callbacks_on_read > 0 {
                    state.callbacks_on_read -= 1;
                    Self::push_revoke(&mut state, 0x8000, 7, 2);
                    Self::push_revoke(&mut state, 0x8001, 8, 3);
                }
                let mut reply_body = Vec::new();
                msg::encode_body(&Msg::Rread { data: b"ok".to_vec() }, &mut reply_body).unwrap();
                let frame = semantic_ext_frame(
                    wire::RREAD,
                    header.tag,
                    &Exts::default(),
                    &reply_body,
                );
                state.outq.extend(frame);
            }
            wire::RLEASE_ACK => {
                let Msg::RleaseAck { qid_path, lease_gen, client_status } =
                    msg::decode_body(header.typ, body).expect("Rlease_ack decodes")
                else {
                    panic!("expected Rlease_ack");
                };
                state.acks.push((header.tag, qid_path, lease_gen, client_status));
            }
            _ => {}
        }
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        let n = state.outq.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = state.outq.pop_front().unwrap();
        }
        Ok(n as u64)
    }

    fn poll_idle(&mut self) -> port::Result<bool> {
        Ok(!self.0.lock().unwrap().outq.is_empty())
    }
}

fn idle_local_mnt() -> (Arc<Mnt>, Arc<std::sync::Mutex<IdleState>>) {
    let state = Arc::new(std::sync::Mutex::new(IdleState::default()));
    let r = Box::new(IdleIo(Arc::clone(&state)));
    let w = Box::new(IdleIo(Arc::clone(&state)));
    let Negotiated::Extended(mnt) =
        Mnt::negotiate_dialect(r, w, 8192, Dialect::LocalExt).expect("local ext negotiation")
    else {
        panic!("expected an extended mount");
    };
    let mnt = Arc::new(mnt);
    assert!(register_idle_mnt(&mnt), "first registration succeeds");
    assert!(!register_idle_mnt(&mnt), "duplicate registration is deduped");
    (mnt, state)
}

static IDLE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn idle_callback_pump_services_callbacks_in_order_without_rpc() {
    let _serial = IDLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mnt, state) = idle_local_mnt();
    let exts = Exts { stream_prio: Some(123), ..Exts::default() };
    {
        let mut st = state.lock().unwrap();
        st.outq.extend(semantic_ext_frame(wire::RCLUNK, 0x8002, &exts, &body(&Msg::Rclunk)));
        IdleIo::push_revoke(&mut st, 0x8000, 7, 2);
        IdleIo::push_revoke(&mut st, 0x8001, 8, 3);
    }
    let serviced = poll_sessions(0);
    assert!(serviced >= 2, "poll_sessions drove the idle mount (serviced={serviced})");
    {
        let st = state.lock().unwrap();
        assert_eq!(
            st.acks,
            vec![(0x8000, 7, 2, 0), (0x8001, 8, 3, 0)],
            "the idle pump serviced the callbacks in arrival order"
        );
    }
    let deferred = mnt.take_callback_frame().expect("non-lease callback stays queued");
    assert_eq!(deferred.frame[4], wire::RCLUNK);
    assert_eq!(u16::from_le_bytes([deferred.frame[5], deferred.frame[6]]), 0x8002);
    assert_eq!(deferred.extensions.mask, exts.mask());
    let parsed = deferred.extensions.parse().expect("preserved TLVs parse");
    assert_eq!(parsed.stream_prio, Some(123));
    assert!(mnt.take_callback_frame().is_none());
    assert_eq!(mnt.callback_len(), 0);
    assert_eq!(mnt.pending_callbacks_len(), 0);
}

#[test]
fn concurrent_rpc_and_idle_callbacks_do_not_deadlock_or_reorder() {
    let _serial = IDLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    port::devmnt::set_contention_hook_for_test(|| {
        std::thread::sleep(std::time::Duration::from_millis(1))
    });
    let (mnt, state) = idle_local_mnt();
    state.lock().unwrap().callbacks_on_read = 1;
    let rpc_mnt = Arc::clone(&mnt);
    let rpc = std::thread::spawn(move || rpc_mnt.read(1, 0, 2).expect("concurrent read"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        poll_sessions(0);
        let acks = state.lock().unwrap().acks.clone();
        if acks.len() >= 2 && rpc.is_finished() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "idle pump + RPC deadlocked");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let data = rpc.join().expect("RPC thread joins");
    assert_eq!(data, b"ok");
    let acks = state.lock().unwrap().acks.clone();
    assert_eq!(
        acks,
        vec![(0x8000, 7, 2, 0), (0x8001, 8, 3, 0)],
        "callback acknowledgements stay in arrival order under RPC contention"
    );
    assert_eq!(state.lock().unwrap().reads, 1);
}
