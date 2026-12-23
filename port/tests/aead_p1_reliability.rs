//! P1 reliable BulkPage gates: ACK/NACK, exact-byte retention, backpressure,
//! standalone metadata ACKs, duplicate suppression and rekey drain/cancel.

mod common;

use common::aead_link::{session_with_config, TestExchange};
use crypto::key::Key;
use crypto::lane::MeshLane;
use port::chan::msg::{self, Msg};
use port::chan::reliability::{
    AckScope, NackLimiter, ReceiveOutcome, ReceiveTracker, ReliabilityError, RetainedStore,
    RttEstimator, TransportIdentity, ack_floor, sack_seq_for_bit, sanitize_sack_bitmap,
};
use port::chan::tlv::{self, Exts, SackNack, LEN_SACK_NACK, RECORD_SACK_NACK};
use port::chan::transport::{
    RekeyIncoming, Role, SealError, Session, TransportConfig,
};
use port::chan::wire;
use port::chan::{
    EXT_SACK_NACK, HEADER_LEN, HEADER_MAC_LEN, IngressReject, IngressStage, NOTAG, PAYLOAD_MAC_LEN,
};
use port::features::{FEAT_DATAGRAM_WINDOW, FEAT_SACK_NACK};

const MSIZE: u32 = 8192;

fn secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = i as u8;
    }
    Key::from_bytes(bytes)
}

fn second_secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0x40 + i as u8;
    }
    Key::from_bytes(bytes)
}

fn reliable_config() -> TransportConfig {
    let mut config = TransportConfig::datagram(MSIZE);
    config.features = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK;
    config
}

fn pair(config: TransportConfig) -> (Session, Session) {
    (
        session_with_config(Role::Client, secret(), config),
        session_with_config(Role::Server, secret(), config),
    )
}

fn bulk_body(tag: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(
        &Msg::Rstream {
            stream_id: 7,
            chunk_seq: tag as u64,
            data: data.to_vec(),
        },
        &mut out,
    )
    .expect("bulk body encodes");
    out
}

fn seal_bulk(session: &mut Session, data: &[u8], tag: u16, now: u64) -> Vec<u8> {
    let body = bulk_body(tag as u32, data);
    session
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            tag,
            [0u8; 8],
            &Exts::default(),
            &body,
            now,
        )
        .expect("BulkPage seals")
}

fn seal_bulk_empty(session: &mut Session, tag: u16, now: u64) -> Vec<u8> {
    session
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            tag,
            [0u8; 8],
            &Exts::default(),
            &[],
            now,
        )
        .expect("zero-payload BulkPage seals")
}

fn deliver(
    session: &mut Session,
    lane: MeshLane,
    packet: &[u8],
    now: u64,
) -> Result<Vec<u8>, IngressReject> {
    let mut buf = packet.to_vec();
    let msize = session.msize();
    let unverified = wire::Unverified::new(&mut buf, msize).expect("bounded packet");
    match session.open_lane_lossy_detailed(lane, unverified, now, true) {
        Ok(verified) => Ok(verified.body().to_vec()),
        Err(reject) => Err(reject),
    }
}

fn header_of(packet: &[u8]) -> wire::Header {
    let bytes: &[u8; HEADER_LEN] = packet[..HEADER_LEN].try_into().expect("header bytes");
    wire::Header::decode(bytes)
}

fn ack_of(packet: &[u8]) -> SackNack {
    let header = header_of(packet);
    assert_eq!(header.ext_mask, EXT_SACK_NACK);
    let area = &packet[HEADER_LEN..HEADER_LEN + header.ext_len as usize];
    let exts = tlv::parse(header.ext_mask, area).expect("ACK TLVs parse");
    exts.sack_nack.expect("ACK carries EXT_SACK_NACK")
}

fn open_control(session: &mut Session, packet: &[u8], now: u64) -> (u16, Msg) {
    let mut buf = packet.to_vec();
    let msize = session.msize();
    let unverified = wire::Unverified::new(&mut buf, msize).expect("bounded control packet");
    let verified = session
        .open_lane_lossy_detailed(MeshLane::Control, unverified, now, true)
        .expect("control packet opens");
    let tag = verified.header().tag;
    let body = verified.body().to_vec();
    let typ = verified.header().typ;
    (tag, msg::decode_body(typ, &body).expect("control body decodes"))
}

fn drive_rekey_exchange(
    client: &mut Session,
    server: &mut Session,
    ce: &mut TestExchange,
    se: &mut TestExchange,
    now: u64,
) {
    let started = if client.rekey_due() {
        client.rekey_step(ce, None, now).expect("client starts exchange")
    } else {
        assert!(server.rekey_due(), "one endpoint must be due");
        let request = server.rekey_step(se, None, now).expect("server requests exchange");
        assert_eq!(request.len(), 1);
        let (tag, msg) = open_control(client, &request[0], now);
        client
            .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
            .expect("client starts exchange")
    };
    assert_eq!(started.len(), 1);
    let (tag, msg) = open_control(server, &started[0], now);
    let rauth = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rauth");
    assert_eq!(rauth.len(), 1);
    let (tag, msg) = open_control(client, &rauth[0], now);
    let twrite = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client sends Twrite");
    assert_eq!(twrite.len(), 1);
    let (tag, msg) = open_control(server, &twrite[0], now);
    let rwrite = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rwrite");
    assert_eq!(rwrite.len(), 1);
    let (tag, msg) = open_control(client, &rwrite[0], now);
    let tread = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client sends Tread");
    assert_eq!(tread.len(), 1);
    let (tag, msg) = open_control(server, &tread[0], now);
    let rread = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rread");
    assert_eq!(rread.len(), 1);
    let (tag, msg) = open_control(client, &rread[0], now);
    let done = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client derives candidate keys");
    assert!(done.is_empty());
}

fn rekey_pair() -> (Session, Session, TestExchange, TestExchange) {
    let mut config = reliable_config();
    config.rekey_after_packets = 1;
    config.rekey_ack_timeout_ms = 10_000;
    let (client, server) = pair(config);
    (
        client,
        server,
        TestExchange::new(vec![second_secret()]),
        TestExchange::new(vec![second_secret()]),
    )
}

fn standalone_ack_packets(packets: &[Vec<u8>]) -> Vec<&Vec<u8>> {
    packets
        .iter()
        .filter(|packet| {
            let h = header_of(packet);
            h.typ == wire::TACK || h.typ == wire::RACK
        })
        .collect()
}

fn retransmitted_bulk_packets(packets: &[Vec<u8>]) -> Vec<&Vec<u8>> {
    packets
        .iter()
        .filter(|packet| {
            let h = header_of(packet);
            h.typ == wire::RSTREAM && h.seq != u64::MAX
        })
        .collect()
}

#[test]
fn aead_transport_stage1_verified_nack_and_cum_ack() {
    let config = reliable_config();
    let (mut client, mut server) = pair(config);
    let body = bulk_body(1, b"vertical-tracer");
    let original = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            0x10,
            [0u8; 8],
            &Exts::default(),
            &body,
            0,
        )
        .expect("BulkPage frame seals and is retained");
    assert_eq!(client.retained_len(), 1);

    let mut corrupted = original.clone();
    corrupted[HEADER_LEN + HEADER_MAC_LEN] ^= 0x5A;
    let reject = deliver(&mut server, MeshLane::BulkPage, &corrupted, 0)
        .expect_err("Stage 2 payload MAC failure is rejected");
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    assert!(reject.payload_mac_failed, "Stage 1 passed and Stage 2 failed");
    assert_eq!(reject.sequence, Some(0));
    assert!(!server.is_closed(), "lossy reliable ingress keeps the session open");

    let nack_packets = server.poll_timers(0).expect("NACK is emitted immediately");
    let nacks = standalone_ack_packets(&nack_packets);
    assert_eq!(nacks.len(), 1, "one authenticated NACK-bearing standalone ACK");
    let nack = nacks[0];
    assert_eq!(nack.len(), 76, "empty-body standalone ACK is exactly 76 bytes");
    let h = header_of(nack);
    assert_eq!(h.typ, wire::RACK, "the server answers with Rack");
    assert_eq!(h.tag, NOTAG);
    assert_eq!(h.flags & wire::FrameFlags::HAS_PAYLOAD, 0);
    assert_eq!(h.fid_handle, [0u8; 8]);
    assert_eq!(h.ext_mask, EXT_SACK_NACK);
    assert_eq!(h.ext_len as usize, RECORD_SACK_NACK);
    assert_eq!(h.seq, 0, "standalone ACKs use Metadata's independent sequence");
    let sn = ack_of(nack);
    assert_eq!(sn.nack_seq, 0, "the NACK names the failed sequence");
    assert_eq!(sn.cum_ack_seq, u64::MAX);
    assert_eq!(sn.sack_bitmap, 0);

    let opened = deliver(&mut client, MeshLane::Metadata, nack, 0)
        .expect("the peer opens the authenticated NACK");
    assert!(opened.is_empty());
    let retransmissions = client.poll_timers(0).expect("NACK retransmits immediately");
    let retx = retransmitted_bulk_packets(&retransmissions);
    assert_eq!(retx.len(), 1, "one exact retransmission");
    assert_eq!(retx[0], &original, "retransmission replays the exact sealed inner packet");
    assert_eq!(client.retained_len(), 1, "the frame stays retained until ACKed");

    let decoded = deliver(&mut server, MeshLane::BulkPage, retx[0], 1)
        .expect("the retransmitted frame authenticates and is accepted");
    assert_eq!(decoded, body);
    assert!(server.poll_timers(5).unwrap_or_default().is_empty());

    let acks = server.poll_timers(6).expect("coalesced ACK after the 5 ms delay");
    let acks = standalone_ack_packets(&acks);
    assert_eq!(acks.len(), 1, "one cumulative ACK");
    let ack = acks[0];
    assert_eq!(ack.len(), 76);
    let sn = ack_of(ack);
    assert_eq!(sn.cum_ack_seq, 0, "cumulative ACK covers sequence zero");
    assert_eq!(sn.sack_bitmap, 0);
    assert_eq!(sn.nack_seq, u64::MAX);
    deliver(&mut client, MeshLane::Metadata, ack, 6).expect("client consumes ACK");
    assert_eq!(client.retained_len(), 0, "cumulative retirement releases storage");
    assert_eq!(client.retained_bytes(), 0);
    assert!(client.poll_timers(1000).expect("no pending timers").is_empty());

    // A Header-MAC failure never produces a NACK and never closes the session.
    let (mut client, mut server) = pair(reliable_config());
    let packet = seal_bulk(&mut client, b"header-failure", 1, 0);
    let mut bad_header = packet.clone();
    bad_header[8] ^= 0x80;
    let reject = deliver(&mut server, MeshLane::BulkPage, &bad_header, 0)
        .expect_err("Header MAC failure");
    assert_eq!(reject.stage, IngressStage::HeaderMac);
    assert!(!reject.payload_mac_failed);
    assert!(
        standalone_ack_packets(&server.poll_timers(0).expect("timer scan")).is_empty(),
        "NACK is only emitted after Stage 1 passes"
    );

    // Replayed payload-corruption storms are suppressed by per-sequence cooldown.
    let (mut client, mut server) = pair(reliable_config());
    let original = seal_bulk(&mut client, b"nack-storm", 2, 0);
    let mut corrupted = original.clone();
    corrupted[HEADER_LEN + HEADER_MAC_LEN] ^= 0x33;
    deliver(&mut server, MeshLane::BulkPage, &corrupted, 0).expect_err("payload MAC");
    let first_packets = server.poll_timers(0).expect("first NACK");
    let first = standalone_ack_packets(&first_packets);
    assert_eq!(first.len(), 1);
    for _ in 0..8 {
        deliver(&mut server, MeshLane::BulkPage, &corrupted, 1).expect_err("still corrupted");
        let packets = server.poll_timers(1).expect("timer scan");
        assert!(
            standalone_ack_packets(&packets).is_empty(),
            "cooldown suppresses repeated NACKs for the same identity"
        );
    }
}

#[test]
fn aead_transport_retransmit_exact_bytes_and_sequence_floor() {
    let config = reliable_config();
    let (mut client, _server) = pair(config);
    let original = seal_bulk(&mut client, b"exact-bytes", 0x21, 0);
    assert!(client.poll_timers(99).expect("scan").is_empty());
    let first = client.poll_timers(100).expect("initial RTO fires");
    let first = retransmitted_bulk_packets(&first);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0], &original, "timeout retransmission is byte-for-byte identical");
    assert!(client.poll_timers(299).expect("scan").is_empty());
    let second = client.poll_timers(300).expect("backoff 2x fires");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0], original, "the backoff retransmission is unchanged");
    assert_eq!(client.poll_timers(700).unwrap().len(), 1);
    assert!(client.poll_timers(1499).unwrap().is_empty());
    assert_eq!(client.poll_timers(1500).unwrap().len(), 1);
    assert!(client.poll_timers(2299).unwrap().is_empty());
    assert_eq!(client.poll_timers(2300).unwrap().len(), 1, "backoff caps at 8x base RTO");

    // RTT estimator clamps into the locked monotonic range.
    let mut estimator = RttEstimator::new();
    assert_eq!(estimator.base_rto_ms(), port::clock::INITIAL_RTO_MS);
    estimator.observe(10);
    assert!((port::clock::MIN_RTO_MS..=port::clock::MAX_BASE_RTO_MS)
        .contains(&estimator.base_rto_ms()));
    estimator.observe(5000);
    assert!(estimator.base_rto_ms() <= port::clock::MAX_BASE_RTO_MS);

    // Sequence floor is enforced from cumulative ACK state; SACK retirement
    // is additive and never moves the floor.
    let scope = AckScope::bulk(crypto::session::Direction::ClientToServer, 0);
    let mut store = RetainedStore::new(48 * 32 * 1024).expect("ceiling accepted");
    for seq in [0u64, 1, 2] {
        let id = TransportIdentity::bulk(crypto::session::Direction::ClientToServer, 0, seq)
            .expect("valid identity");
        store.retain(id, vec![seq as u8; 8], 0).expect("retain");
    }
    store
        .apply_ack(scope, SackNack { cum_ack_seq: 0, sack_bitmap: 0, nack_seq: u64::MAX }, 10)
        .expect("cumulative ACK");
    assert_eq!(store.ack_floor_for(scope), 1);
    assert_eq!(
        store.can_assign(scope, 0, 44),
        Err(ReliabilityError::SequenceWindow),
        "a candidate below ack_floor is refused"
    );
    assert_eq!(store.can_assign(scope, 1, 44), Ok(()));
    assert_eq!(store.can_assign(scope, 48, 44), Ok(()));
    assert_eq!(store.can_assign(scope, 49, 44), Err(ReliabilityError::SequenceWindow));
    assert_eq!(
        store.can_assign(scope, u64::MAX, 44),
        Err(ReliabilityError::SequenceExhausted)
    );

    // Session-level window: 48 unacknowledged frames fill the window; the 49th
    // is backpressured before sealing, and the accepted frames participate.
    let config = reliable_config();
    let (mut client, mut server) = pair(config);
    let mut packets = Vec::new();
    let mut seqs = Vec::new();
    for i in 0..48u16 {
        let packet = seal_bulk_empty(&mut client, i + 1, 0);
        seqs.push(header_of(&packet).seq);
        packets.push(packet);
    }
    assert_eq!(seqs, (0u64..48).collect::<Vec<_>>());
    assert_eq!(client.retained_len(), 48);
    let before = client.try_seal_lane(
        MeshLane::BulkPage,
        wire::RSTREAM,
        100,
        [0u8; 8],
        &Exts::default(),
        &[],
        0,
    );
    assert_eq!(before, Err(SealError::Backpressure));
    assert!(!client.is_closed(), "backpressure does not close the session");
    for packet in &packets {
        deliver(&mut server, MeshLane::BulkPage, packet, 0).expect("every frame accepted");
    }
    let acks = server.poll_timers(5).expect("cumulative ACK for all 48 frames");
    let ack = standalone_ack_packets(&acks);
    assert_eq!(ack.len(), 1);
    assert_eq!(ack_of(ack[0]).cum_ack_seq, 47);
    deliver(&mut client, MeshLane::Metadata, ack[0], 5).expect("client consumes cumulative ACK");
    assert_eq!(client.retained_len(), 0);
    let next = seal_bulk_empty(&mut client, 101, 5);
    assert_eq!(header_of(&next).seq, 48, "next sequence is ack_floor 48");
}

#[test]
fn aead_transport_sack_sentinel_and_retirement_arithmetic() {
    assert_eq!(ack_floor(u64::MAX), 0, "sentinel cumulative means floor zero");
    assert_eq!(ack_floor(0), 1);
    assert_eq!(ack_floor(u64::MAX - 1), u64::MAX);
    assert_eq!(sack_seq_for_bit(u64::MAX, 0), Some(0));
    assert_eq!(sack_seq_for_bit(u64::MAX - 2, 0), Some(u64::MAX - 1));
    assert_eq!(sack_seq_for_bit(u64::MAX - 2, 1), None, "u64::MAX bit is always zero");
    assert_eq!(sack_seq_for_bit(u64::MAX - 2, 2), None, "overflow bits are zero");
    assert_eq!(sack_seq_for_bit(u64::MAX - 1, 0), None);
    assert_eq!(sack_seq_for_bit(0, 63), Some(64));
    assert_eq!(sanitize_sack_bitmap(u64::MAX - 1, u64::MAX), 0);
    assert_eq!(sanitize_sack_bitmap(u64::MAX - 2, 0b111), 0b001);

    let mut tracker = ReceiveTracker::new();
    let scope = (crypto::session::Direction::ClientToServer, 0u32);
    assert_eq!(
        tracker.snapshot(scope.0, scope.1),
        SackNack { cum_ack_seq: u64::MAX, sack_bitmap: 0, nack_seq: u64::MAX }
    );
    let id = |seq| {
        TransportIdentity::bulk(crypto::session::Direction::ClientToServer, 0, seq).unwrap()
    };
    assert_eq!(tracker.record(id(2)).unwrap(), ReceiveOutcome::Accepted);
    let snap = tracker.snapshot(scope.0, scope.1);
    assert_eq!(snap.cum_ack_seq, u64::MAX);
    assert_eq!(snap.sack_bitmap, 1 << 2, "SACK bit k is ack_floor + k");
    assert_eq!(tracker.record(id(0)).unwrap(), ReceiveOutcome::Accepted);
    let snap = tracker.snapshot(scope.0, scope.1);
    assert_eq!(snap.cum_ack_seq, 0);
    assert_eq!(snap.sack_bitmap, 1 << 1, "bit zero is clear after cumulative advance");
    assert_eq!(tracker.record(id(1)).unwrap(), ReceiveOutcome::Accepted);
    let snap = tracker.snapshot(scope.0, scope.1);
    assert_eq!(snap.cum_ack_seq, 2);
    assert_eq!(snap.sack_bitmap, 0);
    assert_eq!(tracker.record(id(1)).unwrap(), ReceiveOutcome::Duplicate);
    assert_eq!(tracker.snapshot(scope.0, scope.1), snap);
    assert_eq_record_max_max(&mut tracker);
    assert!(tracker.covers(id(2)));
    assert!(!tracker.covers(id(3)));
    // NACK suppression for covered sequences.
    let mut limiter = NackLimiter::new();
    assert!(!limiter.note_failure(&tracker, id(2), 0), "covered sequences suppress NACKs");
    assert!(limiter.note_failure(&tracker, id(3), 0));
    assert!(!limiter.note_failure(&tracker, id(3), 19), "per-sequence cooldown");
    assert!(limiter.note_failure(&tracker, id(3), 20));
    assert_eq!(limiter.history_len(), 1);

    // Retained-store arithmetic: sentinel cumulative does not retire; SACK
    // retirement uses ack_floor in both sentinel and ordinary cases.
    let dir = crypto::session::Direction::ClientToServer;
    let scope = AckScope::bulk(dir, 0);
    let mut store = RetainedStore::new(512 * 1024).expect("default accepted");
    for seq in 0..4u64 {
        store
            .retain(TransportIdentity::bulk(dir, 0, seq).unwrap(), vec![seq as u8; 10], 0)
            .expect("retain");
    }
    let sentinel_ack = SackNack { cum_ack_seq: u64::MAX, sack_bitmap: (1 << 1) | (1 << 3), nack_seq: u64::MAX };
    let applied = store.apply_ack(scope, sentinel_ack, 0).expect("sentinel apply");
    assert_eq!(applied.retired.iter().map(|i| i.seq_nonce).collect::<Vec<_>>(), vec![1, 3]);
    assert_eq!(store.retained_seqs(scope), vec![0, 2]);
    assert_eq!(store.ack_floor_for(scope), 0, "sentinel leaves floor zero");
    let applied = store
        .apply_ack(scope, SackNack { cum_ack_seq: 0, sack_bitmap: 0, nack_seq: u64::MAX }, 0)
        .expect("cumulative apply");
    assert_eq!(applied.retired.len(), 1);
    assert_eq!(store.retained_seqs(scope), vec![2]);
    assert_eq!(store.ack_floor_for(scope), 1);
    let applied = store
        .apply_ack(
            scope,
            SackNack { cum_ack_seq: 0, sack_bitmap: 1 << 1, nack_seq: u64::MAX },
            0,
        )
        .expect("ordinary SACK apply");
    assert_eq!(applied.retired.iter().map(|i| i.seq_nonce).collect::<Vec<_>>(), vec![2]);
    assert_eq!(store.ack_floor_for(scope), 1, "SACK retirement never moves the floor");
    assert_eq!(store.retained_bytes(), 0);

    // Near-u64::MAX sentinel/overflow: bits representing u64::MAX or overflow
    // are ignored and never retire or panic.
    let max_scope = AckScope::bulk(dir, 1);
    let mut max_store = RetainedStore::new(4096).expect("small store");
    let near_max = TransportIdentity::bulk(dir, 1, u64::MAX - 1).unwrap();
    max_store.retain(near_max, vec![9; 10], 0).expect("retain near max");
    let applied = max_store
        .apply_ack(
            max_scope,
            SackNack { cum_ack_seq: u64::MAX - 2, sack_bitmap: 0b111, nack_seq: u64::MAX },
            0,
        )
        .expect("near-max apply");
    assert_eq!(applied.retired.iter().map(|i| i.seq_nonce).collect::<Vec<_>>(), vec![u64::MAX - 1]);
    let applied = max_store
        .apply_ack(
            max_scope,
            SackNack { cum_ack_seq: u64::MAX - 1, sack_bitmap: u64::MAX, nack_seq: u64::MAX },
            0,
        )
        .expect("floor-at-max apply");
    assert!(applied.retired.is_empty());
    let applied = max_store
        .apply_ack(
            max_scope,
            SackNack { cum_ack_seq: u64::MAX, sack_bitmap: u64::MAX, nack_seq: u64::MAX },
            0,
        )
        .expect("sentinel max-bitmap apply");
    assert!(applied.retired.is_empty(), "no u64::MAX sequence is ever retired");

    // Monotonicity: stale/regressive ACK info cannot move state backward or
    // unretire frames.
    let mono_scope = AckScope::bulk(dir, 2);
    let mut mono = RetainedStore::new(4096).expect("small store");
    for seq in 0..3u64 {
        mono.retain(TransportIdentity::bulk(dir, 2, seq).unwrap(), vec![7; 10], 0)
            .expect("retain");
    }
    mono.apply_ack(
        mono_scope,
        SackNack { cum_ack_seq: 1, sack_bitmap: 0, nack_seq: u64::MAX },
        0,
    )
    .expect("advance");
    assert_eq!(mono.retained_seqs(mono_scope), vec![2]);
    assert_eq!(mono.ack_floor_for(mono_scope), 2);
    mono.apply_ack(
        mono_scope,
        SackNack { cum_ack_seq: 0, sack_bitmap: 0, nack_seq: u64::MAX },
        1,
    )
    .expect("stale apply");
    assert_eq!(mono.ack_floor_for(mono_scope), 2, "floor never regresses");
    mono.apply_ack(
        mono_scope,
        SackNack { cum_ack_seq: u64::MAX, sack_bitmap: 0, nack_seq: u64::MAX },
        2,
    )
    .expect("sentinel stale apply");
    assert_eq!(mono.ack_floor_for(mono_scope), 2);
    assert_eq!(mono.retained_seqs(mono_scope), vec![2]);

    // SACK retirement across a persistent hole at session level.
    let (mut client, mut server) = pair(reliable_config());
    let p0 = seal_bulk(&mut client, b"zero", 0x30, 0);
    let p1 = seal_bulk(&mut client, b"hole", 0x31, 0);
    let p2 = seal_bulk(&mut client, b"two", 0x32, 0);
    deliver(&mut server, MeshLane::BulkPage, &p0, 0).expect("frame 0");
    deliver(&mut server, MeshLane::BulkPage, &p2, 0).expect("frame 2 arrives while 1 is missing");
    let acks = server.poll_timers(5).expect("SACK ACK");
    let acks = standalone_ack_packets(&acks);
    assert_eq!(acks.len(), 1);
    let sn = ack_of(acks[0]);
    assert_eq!(sn.cum_ack_seq, 0);
    assert_eq!(sn.sack_bitmap, 1 << 1, "floor 1 + bit 1 names sequence 2");
    deliver(&mut client, MeshLane::Metadata, acks[0], 5).expect("client consumes SACK");
    assert_eq!(client.retained_seqs(), vec![1], "SACK retires 2 while keeping the hole 1");
    deliver(&mut server, MeshLane::BulkPage, &p1, 6).expect("hole filled");
    let acks = server.poll_timers(11).expect("cumulative ACK after hole filled");
    let acks = standalone_ack_packets(&acks);
    assert_eq!(acks.len(), 1);
    let sn = ack_of(acks[0]);
    assert_eq!(sn.cum_ack_seq, 2);
    assert_eq!(sn.sack_bitmap, 0);
    deliver(&mut client, MeshLane::Metadata, acks[0], 11).expect("client consumes ACK");
    assert_eq!(client.retained_len(), 0);
}

#[test]
fn aead_transport_standalone_ack_metadata_no_loop() {
    let mut config = reliable_config();
    config.ack_delay_ms = 10;
    let (mut client, mut server) = pair(config);
    let p0 = seal_bulk_empty(&mut client, 1, 0);
    let p1 = seal_bulk_empty(&mut client, 2, 0);
    deliver(&mut server, MeshLane::BulkPage, &p0, 0).expect("zero-payload frame 0");
    deliver(&mut server, MeshLane::BulkPage, &p1, 0).expect("zero-payload frame 1");
    assert!(
        standalone_ack_packets(&server.poll_timers(9).expect("scan")).is_empty(),
        "configured delay waits the full 10 ms"
    );
    let packets = server.poll_timers(10).expect("coalesced ACK");
    let acks = standalone_ack_packets(&packets);
    assert_eq!(acks.len(), 1, "two frames coalesce into one standalone ACK");
    let ack = acks[0];
    assert_eq!(ack.len(), 76);
    assert_eq!(header_of(ack).typ, wire::RACK);
    assert_eq!(header_of(ack).tag, NOTAG);
    let sn = ack_of(ack);
    assert_eq!(sn.cum_ack_seq, 1, "coalesced cumulative ACK");
    assert_eq!(sn.sack_bitmap, 0);

    // Consuming an ACK emits no acknowledgement of the ACK and never loops.
    deliver(&mut client, MeshLane::Metadata, ack, 10).expect("client consumes ACK");
    assert!(standalone_ack_packets(&client.poll_timers(100).expect("scan")).is_empty());
    assert_eq!(client.retained_len(), 0);

    // Piggybacked reverse BulkPage ACK suppresses the standalone timer.
    let (mut client, mut server) = pair(reliable_config());
    let p0 = seal_bulk(&mut client, b"piggyback", 0x40, 0);
    deliver(&mut server, MeshLane::BulkPage, &p0, 0).expect("server receives frame");
    let reverse = seal_bulk(&mut server, b"reverse", 0x41, 2);
    assert_ne!(
        header_of(&reverse).ext_mask & EXT_SACK_NACK,
        0,
        "reverse BulkPage carries current ACK state"
    );
    assert_eq!(ack_of(&reverse).cum_ack_seq, 0);
    deliver(&mut client, MeshLane::BulkPage, &reverse, 2).expect("client consumes piggyback ACK");
    assert_eq!(client.retained_len(), 0, "piggyback ACK retires the frame");
    assert!(
        standalone_ack_packets(&server.poll_timers(5).expect("scan")).is_empty(),
        "recent equivalent piggyback suppresses the standalone ACK"
    );

    // Legacy/feature-disabled behavior is unchanged: no TLV, no timer ACK and
    // no Tack/Rack emission.
    let legacy = TransportConfig::datagram(MSIZE);
    let (mut client, mut server) = pair(legacy);
    let packet = seal_bulk(&mut client, b"legacy", 0x50, 0);
    assert_eq!(header_of(&packet).ext_mask, 0, "legacy BulkPage carries no SACK TLV");
    deliver(&mut server, MeshLane::BulkPage, &packet, 0).expect("legacy frame accepted");
    assert!(server.poll_timers(100).expect("legacy timer scan").is_empty());
    let err = server.try_seal_lane(
        MeshLane::Metadata,
        wire::RACK,
        NOTAG,
        [0u8; 8],
        &Exts { sack_nack: Some(SackNack::default()), ..Exts::default() },
        &[],
        0,
    );
    assert_eq!(err, Err(SealError::Closed));
}

#[test]
fn aead_transport_duplicate_valid_frame_refreshes_ack_without_redispatch() {
    let (mut client, mut server) = pair(reliable_config());
    let body = bulk_body(0x60, b"duplicate-check");
    let original = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            0x60,
            [0u8; 8],
            &Exts::default(),
            &body,
            0,
        )
        .expect("seal");
    let first = deliver(&mut server, MeshLane::BulkPage, &original, 0)
        .expect("first delivery succeeds");
    assert_eq!(first, body);
    let ack = server.poll_timers(5).expect("ACK");
    let ack = standalone_ack_packets(&ack);
    assert_eq!(ack.len(), 1);
    deliver(&mut client, MeshLane::Metadata, ack[0], 5).expect("ACK consumed");
    assert_eq!(client.retained_len(), 0);

    let reject = deliver(&mut server, MeshLane::BulkPage, &original, 6)
        .expect_err("duplicate valid frame returns no decoded body");
    assert_eq!(reject.stage, IngressStage::Replay);
    assert!(reject.duplicate);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.payload_mac_failed);
    assert!(
        standalone_ack_packets(&server.poll_timers(10).expect("scan")).is_empty(),
        "duplicate schedules a refreshed ACK after the delay"
    );
    let refreshed = server.poll_timers(11).expect("refreshed ACK");
    let refreshed = standalone_ack_packets(&refreshed);
    assert_eq!(refreshed.len(), 1, "duplicate valid frame refreshes ACK state");
    assert_eq!(ack_of(refreshed[0]).cum_ack_seq, 0);
    deliver(&mut client, MeshLane::Metadata, refreshed[0], 11).expect("ACK consumed");

    // A corrupted duplicate is not valid: it never refreshes ACK state.
    let mut corrupted = original.clone();
    corrupted[HEADER_LEN + HEADER_MAC_LEN] ^= 0x7F;
    let reject = deliver(&mut server, MeshLane::BulkPage, &corrupted, 12)
        .expect_err("corrupted duplicate returns replay rejection");
    assert_eq!(reject.stage, IngressStage::Replay);
    assert!(reject.duplicate);
    assert!(
        standalone_ack_packets(&server.poll_timers(17).expect("scan")).is_empty(),
        "invalid duplicate never refreshes ACK state"
    );

    // ACK loss: the duplicate refresh delivers a new ACK that retires storage.
    let (mut client, mut server) = pair(reliable_config());
    let original = seal_bulk(&mut client, b"ack-loss", 0x61, 0);
    deliver(&mut server, MeshLane::BulkPage, &original, 0).expect("accepted");
    let lost = server.poll_timers(5).expect("first ACK");
    assert_eq!(standalone_ack_packets(&lost).len(), 1);
    // drop `lost`; the client has not retired the frame
    assert_eq!(client.retained_len(), 1);
    deliver(&mut server, MeshLane::BulkPage, &original, 6).expect_err("duplicate");
    let reack = server.poll_timers(11).expect("refreshed ACK");
    let reack = standalone_ack_packets(&reack);
    assert_eq!(reack.len(), 1);
    deliver(&mut client, MeshLane::Metadata, reack[0], 11).expect("ACK consumed");
    assert_eq!(client.retained_len(), 0);
}

#[test]
fn aead_transport_retained_byte_and_sequence_backpressure() {
    assert_eq!(
        TransportConfig::default().max_retained_bytes,
        port::chan::reliability::DEFAULT_MAX_RETAINED_BYTES
    );
    assert_eq!(
        port::chan::reliability::DEFAULT_MAX_RETAINED_BYTES,
        512 * 1024
    );
    assert_eq!(
        port::chan::reliability::MAX_RETAINED_BYTES_CEILING,
        48 * 32 * 1024
    );
    let mut too_big = reliable_config();
    too_big.max_retained_bytes =
        port::chan::reliability::MAX_RETAINED_BYTES_CEILING + 1;
    assert!(too_big.validate().is_err(), "configured ceiling is enforced");
    let mut exact = reliable_config();
    exact.max_retained_bytes = port::chan::reliability::MAX_RETAINED_BYTES_CEILING;
    assert!(exact.validate().is_ok());
    assert_eq!(
        RetainedStore::new(port::chan::reliability::MAX_RETAINED_BYTES_CEILING + 1).err(),
        Some(ReliabilityError::InvalidRetentionLimit)
    );

    let mut config = reliable_config();
    config.max_retained_bytes = 100;
    let (mut client, mut server) = pair(config);
    assert_eq!(client.max_retained_bytes(), 100);
    let p0 = seal_bulk_empty(&mut client, 0x70, 0);
    let p1 = seal_bulk_empty(&mut client, 0x71, 0);
    assert!(!p0.is_empty() && !p1.is_empty());
    assert_eq!(client.retained_len(), 2);
    let over = client.try_seal_lane(
        MeshLane::BulkPage,
        wire::RSTREAM,
        0x72,
        [0u8; 8],
        &Exts::default(),
        &[],
        0,
    );
    assert_eq!(over, Err(SealError::Backpressure), "byte ceiling backpressures before sealing");
    assert!(!client.is_closed());
    assert!(!client.keys_zeroized());
    assert_eq!(client.retained_len(), 2);
    deliver(&mut server, MeshLane::BulkPage, &p0, 0).expect("frame 0");
    deliver(&mut server, MeshLane::BulkPage, &p1, 0).expect("frame 1");
    let acks = server.poll_timers(5).expect("ACK");
    let acks = standalone_ack_packets(&acks);
    assert_eq!(acks.len(), 1);
    deliver(&mut client, MeshLane::Metadata, acks[0], 5).expect("ACK");
    assert_eq!(client.retained_bytes(), 0);
    let next = seal_bulk_empty(&mut client, 0x72, 5);
    assert_eq!(header_of(&next).seq, 2, "backpressure consumed no sequence number");

    // Byte budget uses exact sealed packet length (including TLVs and MACs).
    let mut tiny = RetainedStore::new(60).expect("small store");
    tiny.retain(TransportIdentity::bulk(crypto::session::Direction::ClientToServer, 0, 0).unwrap(), vec![0; 40], 0)
        .expect("first fits");
    assert_eq!(
        tiny.retain(TransportIdentity::bulk(crypto::session::Direction::ClientToServer, 0, 1).unwrap(), vec![0; 21], 0),
        Err(ReliabilityError::RetainedByteLimit)
    );
    assert_eq!(tiny.retained_bytes(), 40);
}

#[test]
fn aead_transport_rekey_drains_client_and_server_bulk_directions() {
    let (mut client, mut server, mut ce, mut se) = rekey_pair();
    let c2s_original = seal_bulk(&mut client, b"client-to-server", 0x80, 0);
    let s2c_original = seal_bulk(&mut server, b"server-to-client", 0x81, 0);
    assert_eq!(client.retained_len(), 1);
    assert_eq!(server.retained_len(), 1);
    assert!(client.rekey_due());
    assert!(server.rekey_due());

    drive_rekey_exchange(&mut client, &mut server, &mut ce, &mut se, 0);
    assert_eq!(client.generation(), 1);
    assert_eq!(server.generation(), 1);

    // The client drains its c2s gen-0 frame before sending its marker.
    assert!(client.rekey_step(&mut ce, None, 0).expect("drain scan").is_empty());
    let paused = client.try_seal_lane(
        MeshLane::BulkPage,
        wire::RSTREAM,
        0x82,
        [0u8; 8],
        &Exts::default(),
        &[],
        0,
    );
    assert_eq!(paused, Err(SealError::Backpressure), "new BulkPage sends are paused during drain");
    assert!(!client.is_closed());

    // Deliver the retained frames and let both sides' timers emit ACKs.
    deliver(&mut server, MeshLane::BulkPage, &c2s_original, 0).expect("server accepts c2s gen 0");
    deliver(&mut client, MeshLane::BulkPage, &s2c_original, 0).expect("client accepts s2c gen 0");
    let c2s_acks = server.poll_timers(5).expect("server ACK for c2s");
    let c2s_acks = standalone_ack_packets(&c2s_acks);
    assert_eq!(c2s_acks.len(), 1);
    deliver(&mut client, MeshLane::Metadata, c2s_acks[0], 5).expect("client applies c2s ACK");
    assert_eq!(client.retained_len(), 0, "client c2s retained frame retired");
    let s2c_acks = client.poll_timers(5).expect("client ACK for s2c");
    let s2c_acks = standalone_ack_packets(&s2c_acks);
    assert_eq!(s2c_acks.len(), 1);
    deliver(&mut server, MeshLane::Metadata, s2c_acks[0], 5).expect("server applies s2c ACK");
    assert_eq!(server.retained_len(), 0, "server s2c retained frame retired");

    // Client marker cutover.
    let marker = client.rekey_step(&mut ce, None, 5).expect("client sends marker");
    assert_eq!(marker.len(), 1);
    assert_eq!(header_of(&marker[0]).typ, wire::TREKEY);
    let (tag, msg) = open_control(&mut server, &marker[0], 5);
    let Msg::Trekey { kind, generation, .. } = &msg else { panic!("expected Trekey") };
    assert_eq!(*kind, msg::REKEY_MARKER);
    assert_eq!(*generation, 1);
    let ack = server
        .rekey_step(&mut se, Some(RekeyIncoming { tag, message: &msg }), 5)
        .expect("server accepts marker");
    assert_eq!(ack.len(), 1);
    let (tag, msg) = open_control(&mut client, &ack[0], 5);
    client
        .rekey_step(&mut ce, Some(RekeyIncoming { tag, message: &msg }), 5)
        .expect("client accepts c2s ACK");
    assert_eq!(client.send_generation(), 1);
    assert_eq!(server.generation(), 1);

    // The client cut over and does not resume gen 0 while the server drains.
    let client_new = seal_bulk(&mut client, b"new-generation", 0x83, 6);
    assert_eq!(header_of(&client_new).seq, 0, "new generation resets sequence space");

    // Server marker cutover for the s2c direction.
    let marker = server.rekey_step(&mut se, None, 6).expect("server sends marker");
    assert_eq!(marker.len(), 1);
    assert_eq!(header_of(&marker[0]).typ, wire::RREKEY);
    let (tag, msg) = open_control(&mut client, &marker[0], 6);
    let ack = client
        .rekey_step(&mut ce, Some(RekeyIncoming { tag, message: &msg }), 6)
        .expect("client accepts server marker");
    assert_eq!(ack.len(), 1);
    let (tag, msg) = open_control(&mut server, &ack[0], 6);
    server
        .rekey_step(&mut se, Some(RekeyIncoming { tag, message: &msg }), 6)
        .expect("server accepts s2c ACK");
    assert_eq!(server.send_generation(), 1);
    assert!(!client.rekey_in_progress());
    assert!(!server.rekey_in_progress());
    deliver(&mut server, MeshLane::BulkPage, &client_new, 6)
        .expect("new-generation frame authenticates on the peer");
}

#[test]
fn aead_transport_rekey_cancel_valid_in_either_direction_before_cutover() {
    // Client control direction: Trekey cancel.
    let (mut client, mut server, mut ce, mut se) = rekey_pair();
    let retained = seal_bulk(&mut client, b"unacked-client", 0x90, 0);
    drive_rekey_exchange(&mut client, &mut server, &mut ce, &mut se, 0);
    assert!(client.rekey_step(&mut ce, None, 0).expect("drain starts").is_empty());
    let cancel = client.rekey_step(&mut ce, None, 5000).expect("drain timeout cancels");
    assert_eq!(cancel.len(), 1);
    assert_eq!(header_of(&cancel[0]).typ, wire::TREKEY);
    let (tag, msg) = open_control(&mut server, &cancel[0], 5000);
    let Msg::Trekey { kind, generation, confirm } = &msg else { panic!("expected Trekey cancel") };
    assert_eq!(*kind, msg::REKEY_CANCEL);
    assert_eq!(*generation, 1);
    assert_eq!(confirm, &[0u8; 32]);
    server
        .rekey_step(&mut se, Some(RekeyIncoming { tag, message: &msg }), 5000)
        .expect("server accepts cancel before cutover");
    assert_eq!(client.generation(), 0, "client resumes generation g");
    assert_eq!(server.generation(), 0, "server resumes generation g");
    assert_eq!(client.send_generation(), 0);
    assert_eq!(server.send_generation(), 0);
    assert_eq!(client.retained_len(), 1, "unacknowledged data is not silently abandoned");
    assert_eq!(
        client.retained_packet(0).as_deref(),
        Some(retained.as_slice()),
        "retained bytes survive cancellation"
    );
    assert!(!client.is_closed() && !server.is_closed());
    let resumed = seal_bulk(&mut client, b"resumed-g", 0x91, 5000);
    assert_eq!(header_of(&resumed).seq, 1, "resumed generation continues its sequence");
    deliver(&mut server, MeshLane::BulkPage, &resumed, 5000)
        .expect("resumed generation g frame authenticates");

    // Server control direction: Rrekey cancel.
    let (mut client, mut server, mut ce, mut se) = rekey_pair();
    let retained = seal_bulk(&mut server, b"unacked-server", 0x92, 0);
    drive_rekey_exchange(&mut client, &mut server, &mut ce, &mut se, 0);
    assert!(server.rekey_step(&mut se, None, 0).expect("drain starts").is_empty());
    let cancel = server.rekey_step(&mut se, None, 5000).expect("server drain timeout cancels");
    assert_eq!(cancel.len(), 1);
    assert_eq!(header_of(&cancel[0]).typ, wire::RREKEY);
    let (tag, msg) = open_control(&mut client, &cancel[0], 5000);
    let Msg::Rrekey { kind, generation, confirm } = &msg else { panic!("expected Rrekey cancel") };
    assert_eq!(*kind, msg::REKEY_CANCEL);
    assert_eq!(*generation, 1);
    assert_eq!(confirm, &[0u8; 32]);
    client
        .rekey_step(&mut ce, Some(RekeyIncoming { tag, message: &msg }), 5000)
        .expect("client accepts server cancel before cutover");
    assert_eq!(client.generation(), 0);
    assert_eq!(server.generation(), 0);
    assert_eq!(server.retained_len(), 1);
    assert_eq!(server.retained_packet(0).as_deref(), Some(retained.as_slice()));
    let resumed = seal_bulk(&mut server, b"resumed-s2c", 0x93, 5000);
    assert_eq!(header_of(&resumed).seq, 1);
    deliver(&mut client, MeshLane::BulkPage, &resumed, 5000)
        .expect("resumed s2c generation frame authenticates");
}

#[test]
fn aead_transport_rekey_marker_cancel_crossing_fails_closed() {
    let (mut client, mut server, mut ce, mut se) = rekey_pair();
    let _server_retained = seal_bulk(&mut server, b"server-retained", 0xA0, 0);
    drive_rekey_exchange(&mut client, &mut server, &mut ce, &mut se, 0);
    // Client has nothing retained: it cuts over and sends MARKER.
    let marker = client.rekey_step(&mut ce, None, 0).expect("client marker");
    assert_eq!(marker.len(), 1);
    assert_eq!(client.send_generation(), 1);
    // Server has a retained s2c frame: its drain times out and it sends CANCEL.
    assert!(server.rekey_step(&mut se, None, 0).expect("server drain starts").is_empty());
    let cancel = server.rekey_step(&mut se, None, 5000).expect("server cancel");
    assert_eq!(cancel.len(), 1);
    let (ctag, cmsg) = open_control(&mut client, &cancel[0], 5000);
    assert!(
        client
            .rekey_step(&mut ce, Some(RekeyIncoming { tag: ctag, message: &cmsg }), 5000)
            .is_err(),
        "CANCEL crossing an already-sent MARKER fails closed"
    );
    assert!(client.is_closed());
    assert!(client.keys_zeroized());
    let (mtag, mmsg) = open_control(&mut server, &marker[0], 5000);
    assert!(
        server
            .rekey_step(&mut se, Some(RekeyIncoming { tag: mtag, message: &mmsg }), 5000)
            .is_err(),
        "MARKER for a cancelled candidate fails closed"
    );
    assert!(server.is_closed());
    assert!(server.keys_zeroized());
}

#[test]
fn aead_transport_rekey_never_resumes_cutover_generation() {
    let (mut client, mut server, mut ce, mut se) = rekey_pair();
    let _server_retained = seal_bulk(&mut server, b"server-still-draining", 0xB0, 0);
    drive_rekey_exchange(&mut client, &mut server, &mut ce, &mut se, 0);
    // Client cuts over c2s and keeps g+1.
    let marker = client.rekey_step(&mut ce, None, 0).expect("client marker");
    assert_eq!(marker.len(), 1);
    let (tag, msg) = open_control(&mut server, &marker[0], 0);
    let ack = server
        .rekey_step(&mut se, Some(RekeyIncoming { tag, message: &msg }), 0)
        .expect("server accepts marker");
    assert_eq!(ack.len(), 1);
    let (tag, msg) = open_control(&mut client, &ack[0], 0);
    client
        .rekey_step(&mut ce, Some(RekeyIncoming { tag, message: &msg }), 0)
        .expect("client accepts ACK");
    assert_eq!(client.generation(), 1);
    assert_eq!(client.send_generation(), 1);
    // Pre-build a post-cutover CANCEL from the server's still-old control keys.
    let cancel_msg = Msg::Rrekey {
        kind: msg::REKEY_CANCEL,
        generation: 1,
        confirm: [0u8; 32],
    };
    let mut cancel_body = Vec::new();
    msg::encode_body(&cancel_msg, &mut cancel_body).expect("cancel body");
    let cancel_packet = server
        .try_seal_lane(
            MeshLane::Control,
            wire::RREKEY,
            NOTAG,
            [0u8; 8],
            &Exts::default(),
            &cancel_body,
            0,
        )
        .expect("server seals cancel with old control keys");
    // Server's own s2c direction has not cut over and still has retained gen-0
    // frames. Its drain times out after the c2s direction cut over: it must
    // fail closed rather than cancel/resume g.
    assert!(server.rekey_step(&mut se, None, 0).expect("drain starts").is_empty());
    assert!(
        server.rekey_step(&mut se, None, 5000).is_err(),
        "drain timeout after opposite-direction cutover fails closed"
    );
    assert!(server.is_closed());
    assert!(server.keys_zeroized());
    // The cutover client never resumed generation g.
    assert_eq!(client.generation(), 1);
    assert_eq!(client.send_generation(), 1);
    let next = seal_bulk(&mut client, b"still-gen-1", 0xB1, 5000);
    assert_eq!(header_of(&next).seq, 0);
    // A cancel after cutover is a protocol violation and fails closed.
    let (ctag, cmsg) = open_control(&mut client, &cancel_packet, 5000);
    assert!(
        client
            .rekey_step(&mut ce, Some(RekeyIncoming { tag: ctag, message: &cmsg }), 5000)
            .is_err()
    );
    assert!(client.is_closed());
    assert!(client.keys_zeroized());
}

fn assert_eq_record_max_max(tracker: &mut ReceiveTracker) {
    let invalid = TransportIdentity {
        direction: crypto::session::Direction::ClientToServer,
        generation: 0,
        lane: MeshLane::BulkPage,
        seq_nonce: u64::MAX,
    };
    assert_eq!(tracker.record(invalid), Err(ReliabilityError::InvalidIdentity));
}

#[test]
fn aead_transport_tlv_overhead_never_exceeds_msize() {
    assert_eq!(msg::opcode(&Msg::Tack), wire::TACK);
    assert_eq!(msg::opcode(&Msg::Rack), wire::RACK);
    assert_eq!(msg::decode_body(wire::TACK, &[]), Ok(Msg::Tack));
    assert_eq!(msg::decode_body(wire::RACK, &[]), Ok(Msg::Rack));
    assert!(msg::decode_body(wire::RACK, b"x").is_err(), "Tack/Rack bodies are empty");
    let mut bench = Vec::new();
    msg::encode_body(&Msg::Tack, &mut bench).expect("Tack encodes");
    assert!(bench.is_empty());
    let sn = SackNack {
        cum_ack_seq: 0x0102_0304_0506_0708,
        sack_bitmap: 0x1112_1314_1516_1718,
        nack_seq: 0x2122_2324_2526_2728,
    };
    let mut value = [0u8; LEN_SACK_NACK];
    value[0..8].copy_from_slice(&sn.cum_ack_seq.to_le_bytes());
    value[8..16].copy_from_slice(&sn.sack_bitmap.to_le_bytes());
    value[16..24].copy_from_slice(&sn.nack_seq.to_le_bytes());
    assert_eq!(sn.to_bytes(), value);
    assert_eq!(SackNack::from_bytes(&value), sn);
    let mut record = Vec::new();
    record.push(8);
    record.push(0);
    record.extend_from_slice(&(LEN_SACK_NACK as u16).to_le_bytes());
    record.extend_from_slice(&value);
    record.extend_from_slice(&[0u8; 4]);
    assert_eq!(record.len(), 32);
    assert_eq!(RECORD_SACK_NACK, 32);
    let exts = Exts { sack_nack: Some(sn), ..Exts::default() };
    assert_eq!(exts.mask(), EXT_SACK_NACK);
    assert_eq!(exts.encoded_len(), RECORD_SACK_NACK);
    let mut encoded = Vec::new();
    tlv::encode(&exts, &mut encoded);
    assert_eq!(encoded, record);
    let parsed = tlv::parse(EXT_SACK_NACK, &encoded).expect("SACK record parses");
    assert_eq!(parsed.sack_nack, Some(sn));
    assert_eq!(parsed.skipped_advisory_mask, 0, "bit 8 is known typed");

    // Fixed length, reserved, padding, duplicate and ordering strictness.
    assert!(tlv::parse(EXT_SACK_NACK, &record[..31]).is_err(), "truncated record");
    let mut bad_len = record.clone();
    bad_len[2..4].copy_from_slice(&(LEN_SACK_NACK as u16 + 1).to_le_bytes());
    assert!(tlv::parse(EXT_SACK_NACK, &bad_len).is_err(), "wrong value length");
    let mut bad_reserved = record.clone();
    bad_reserved[1] = 1;
    assert!(tlv::parse(EXT_SACK_NACK, &bad_reserved).is_err(), "nonzero reserved");
    let mut bad_pad = record.clone();
    bad_pad[31] = 1;
    assert!(tlv::parse(EXT_SACK_NACK, &bad_pad).is_err(), "nonzero padding");
    let mut trailing = record.clone();
    trailing.extend_from_slice(&[0u8; 8]);
    assert!(tlv::parse(EXT_SACK_NACK, &trailing).is_err(), "trailing bytes");
    let mut duplicate = record.clone();
    duplicate.extend_from_slice(&record);
    assert!(tlv::parse(EXT_SACK_NACK, &duplicate).is_err(), "duplicate type");
    let mut out_of_order = record.clone();
    out_of_order.extend_from_slice(&[0, 0, 8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(
        tlv::parse(EXT_SACK_NACK | port::chan::EXT_DEADLINE, &out_of_order).is_err(),
        "record order is ascending"
    );
    assert!(tlv::parse(0, &record).is_err(), "record type not in mask");

    // Capacity accounting includes the 32-byte record.
    let capacity_exts = Exts { sack_nack: Some(sn), ..Exts::default() };
    let cap = wire::data_capacity_with(MSIZE, wire::RREAD, &capacity_exts);
    assert_eq!(
        wire::packet_len(capacity_exts.encoded_len(), 4 + cap as usize, MSIZE),
        Ok(MSIZE),
        "capacity plus TLV overhead lands exactly at msize"
    );
    assert!(
        wire::packet_len(capacity_exts.encoded_len(), 5 + cap as usize, MSIZE).is_err(),
        "one byte over msize is refused"
    );
    // Include the capability/stream overhead too: capacity never undercounts.
    let combo = Exts {
        stream_prio: Some(0x8000_0000),
        sack_nack: Some(sn),
        ..Exts::default()
    };
    let cap = wire::data_capacity_with(MSIZE, wire::RSTREAM, &combo);
    assert_eq!(
        wire::packet_len(combo.encoded_len(), 16 + cap as usize, MSIZE),
        Ok(MSIZE)
    );

    // Sealing with a piggybacked ACK fits at the computed capacity.
    let (mut client, mut server) = pair(reliable_config());
    let frame = seal_bulk(&mut client, b"capacity", 0xC0, 0);
    deliver(&mut server, MeshLane::BulkPage, &frame, 0).expect("receive");
    let piggyback_exts = Exts {
        sack_nack: Some(sn),
        ..Exts::default()
    };
    let max_data = wire::data_capacity_with(MSIZE, wire::RSTREAM, &piggyback_exts) as usize;
    let mut body = bulk_body(0xC1, &vec![0x55; max_data]);
    assert_eq!(body.len(), 16 + max_data);
    let sealed = server
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            0xC1,
            [0u8; 8],
            &Exts::default(),
            &body,
            0,
        )
        .expect("sealed at exact capacity");
    assert!(sealed.len() as u32 <= MSIZE);
    body.clear();
    let _ = HEADER_LEN + HEADER_MAC_LEN + PAYLOAD_MAC_LEN;
}

#[test]
fn nack_pending_and_history_state_stays_bounded() {
    let tracker = ReceiveTracker::new();
    let mut limiter = NackLimiter::new();
    let direction = crypto::session::Direction::ClientToServer;
    for round in 0..400u64 {
        let seq = round % 200;
        let identity = TransportIdentity::bulk(direction, 0, seq).unwrap();
        // Advance time past both the per-sequence cooldown and rate window.
        let _ = limiter.note_failure(&tracker, identity, round * 1000);
    }
    assert!(limiter.history_len() <= port::chan::reliability::NACK_HISTORY_MAX);
    assert!(limiter.pending_len() <= port::chan::reliability::NACK_HISTORY_MAX);
}
