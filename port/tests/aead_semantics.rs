//! The extended-semantics pins (DIST-01, DIST-02, DIST-05): prefix-atomic
//! `Tcompound`, credit-controlled `Tstream`/`Rstream`, and `Treclaim`'s
//! grace-window sweep (plan 06-09).

use crypto::key::Key;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use crypto::lane::MeshLane;
use port::chan::transport::{Handshake, Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{FID_CURRENT, NOTAG};
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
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
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec() }),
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
    let session = session.expect("the final Tread finishes the session");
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
            &Exts::default(),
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
    let Msg::Rcompound { num_completed, status, result_stream } =
        msg::decode_body(verified.header().typ, verified.body()).expect("Rcompound decodes")
    else {
        panic!("expected Rcompound");
    };
    (num_completed, status, decode_results(&result_stream))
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
    let mut table = port::fid::FidTable::synthetic(Key::from_bytes([9u8; 32]), 1);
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
