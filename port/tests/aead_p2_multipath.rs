//! P2 BulkPage multipath gates: fixed four-route `MeshPeer` table,
//! stream/RPC affinity scheduling, one outstanding frame per stream, exact
//! inner-packet failover, rekey-only `path_epoch_le`, and global P1
//! sequence/byte/replay windows across routes.

mod common;

use std::collections::BTreeMap;

use common::aead_link::{session_with_config, TestExchange};
use crypto::key::Key;
use crypto::lane::MeshLane;
use port::chan::msg::{self, Msg};
use port::chan::transport::{RekeyIncoming, Role, Session, TransportConfig};
use port::chan::tlv::Exts;
use port::chan::wire::{self, MeshRouteHeader};
use port::chan::{IngressStage, MESH_ROUTE_HDR_LEN};
use port::exportfs::ExportSession;
use port::features::{
    FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_SACK_NACK, FeatureMask,
};
use port::mesh_route::{
    AffinityKey, Endpoint, MeshPeer, MeshRouteError, RouteHealth, RouteId, RouteSealError,
    RouteTable, MAX_ROUTES, ROUTE_RTT_MAX_SAMPLE_MS,
};

const MSIZE: u32 = 8192;
const PAGE_LEN: usize = 4096;
const MP_FEATURES: FeatureMask = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;

fn secret() -> Key {
    Key::from_bytes([0x33; 32])
}

fn second_secret() -> Key {
    Key::from_bytes([0x44; 32])
}

fn multipath_config(msize: u32) -> TransportConfig {
    let mut config = TransportConfig::datagram(msize);
    config.features = MP_FEATURES;
    config
}

fn session_pair(config: TransportConfig) -> (Session, Session) {
    (
        session_with_config(Role::Client, secret(), config),
        session_with_config(Role::Server, secret(), config),
    )
}

fn endpoint(local: u8, last: u8, port: u16) -> Endpoint {
    let mut addr = [0u8; 16];
    addr[0] = local;
    addr[10] = 0xff;
    addr[11] = 0xff;
    addr[12] = 10;
    addr[13] = 0;
    addr[14] = 0;
    addr[15] = last;
    Endpoint::new(addr, port)
}

fn encode(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("body encodes");
    out
}

fn tstream_stream_id(body: &[u8]) -> u32 {
    u32::from_le_bytes([body[8], body[9], body[10], body[11]])
}

fn tstream_offset(body: &[u8]) -> u64 {
    u64::from_le_bytes(body[12..20].try_into().expect("offset"))
}

fn tstream_data(body: &[u8]) -> &[u8] {
    &body[28..]
}

fn page_body(stream_id: u32, page: u64, data: &[u8]) -> Vec<u8> {
    page_body_with_handle([0u8; 8], stream_id, page, data)
}

fn page_body_with_handle(
    fid_handle: [u8; 8],
    stream_id: u32,
    page: u64,
    data: &[u8],
) -> Vec<u8> {
    encode(&Msg::Tstream {
        fid_handle,
        stream_id,
        flags: msg::STREAM_DATA,
        offset: page * PAGE_LEN as u64,
        count: data.len() as u32,
        data: data.to_vec(),
    })
}

fn open_body(file_handle: [u8; 8], stream_id: u32) -> Vec<u8> {
    encode(&Msg::Tstream {
        fid_handle: file_handle,
        stream_id,
        flags: msg::STREAM_OPEN_WRITE,
        offset: 0,
        count: 0,
        data: Vec::new(),
    })
}

fn page_pattern(stream: usize, page: usize) -> Vec<u8> {
    (0..PAGE_LEN)
        .map(|i| ((stream * 37 + page * 11 + i) & 0xff) as u8)
        .collect()
}

fn outer_of(datagram: &[u8]) -> MeshRouteHeader {
    MeshRouteHeader::from_bytes(datagram).expect("route header")
}

fn inner_of(datagram: &[u8]) -> &[u8] {
    &datagram[MESH_ROUTE_HDR_LEN..]
}

fn build_peers(config: TransportConfig) -> (MeshPeer, MeshPeer, [Endpoint; 2], [Endpoint; 2]) {
    let (client_session, server_session) = session_pair(config);
    let client_node = [0x11; 16];
    let server_node = [0x22; 16];
    let client_eps = [endpoint(1, 1, 4001), endpoint(1, 2, 4002)];
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let client = MeshPeer::with_routes(client_node, server_node, &server_eps, client_session);
    let server = MeshPeer::with_routes(server_node, client_node, &client_eps, server_session);
    (client, server, client_eps, server_eps)
}

struct Sim {
    client: MeshPeer,
    server: MeshPeer,
    client_eps: [Endpoint; 2],
    server_eps: [Endpoint; 2],
    now: u64,
}

impl Sim {
    fn new(config: TransportConfig) -> Self {
        let (client, server, client_eps, server_eps) = build_peers(config);
        Sim { client, server, client_eps, server_eps, now: 0 }
    }

    fn seal_stream(&mut self, stream_id: u32, tag: u16, page: u64, data: &[u8]) -> Vec<u8> {
        let body = page_body(stream_id, page, data);
        self.client
            .try_seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                tag,
                [0u8; 8],
                &Exts::default(),
                &body,
                self.now,
            )
            .expect("multipath stream frame seals")
    }

    fn route_of_stream(&self, stream_id: u32) -> Option<RouteId> {
        self.client.affinity_route(AffinityKey::Stream(stream_id))
    }

    /// Deliver one client BulkPage datagram on `route_id`, let the server's
    /// coalesced ACK fire, and deliver that ACK back to the client.
    fn deliver_and_ack(&mut self, route_id: RouteId, mut datagram: Vec<u8>) -> Vec<u8> {
        let (accepted_route, body) = self
            .server
            .receive_routed_detailed(self.client_eps[route_id as usize], &mut datagram, self.now)
            .expect("server authenticates the client datagram");
        assert_eq!(accepted_route, Some(route_id), "server route id matches the wire route");
        self.now += 6;
        let ack_src_route = if self
            .client
            .route_info(0)
            .is_some_and(|route| route.health != RouteHealth::Healthy)
            && self
                .client
                .route_info(1)
                .is_some_and(|route| route.health == RouteHealth::Healthy)
        {
            1
        } else {
            0
        };
        for routed in self.server.poll_routed_timers(self.now).expect("server timers") {
            assert_eq!(routed.route_id, 0, "metadata ACKs stay on the primary route");
            let mut ack = routed.datagram;
            self.client
                .receive_routed_detailed(self.server_eps[ack_src_route], &mut ack, self.now)
                .expect("client accepts the standalone ACK");
        }
        self.now += 1;
        body
    }

    fn fault_route(&mut self, route_id: RouteId) {
        let _ = self.client.mark_route_failed(route_id);
    }
}

#[test]
fn aead_transport_multipath_vertical_tracer_two_streams() {
    let mut sim = Sim::new(multipath_config(MSIZE));
    let d0 = page_pattern(0, 0);
    let d1 = page_pattern(1, 0);

    let first = sim.seal_stream(10, 1, 0, &d0);
    let second = sim.seal_stream(11, 2, 0, &d1);
    let r0 = sim.route_of_stream(10).expect("stream 10 has a route");
    let r1 = sim.route_of_stream(11).expect("stream 11 has a route");
    assert_ne!(r0, r1, "two independent streams acquire two different routes");
    assert_eq!(sim.client.outstanding_for(AffinityKey::Stream(10)), Some(0));
    assert_eq!(sim.client.outstanding_for(AffinityKey::Stream(11)), Some(1));

    // The stream-11 route-1 frame completes normally; route 0 is dropped and
    // stream 10's frame times out and rebinds to route 1 without re-sealing
    // its inner bytes.
    let body11 = sim.deliver_and_ack(r1, second);
    assert_eq!(tstream_stream_id(&body11), 11);
    sim.now += 100;
    let retransmits = sim.client.poll_routed_timers(sim.now).expect("client timers");
    assert_eq!(retransmits.len(), 1);
    let failover = &retransmits[0];
    assert_ne!(failover.route_id, r0, "timeout failover picks another route");
    assert_eq!(inner_of(&failover.datagram), inner_of(&first), "inner bytes are identical");
    assert_eq!(sim.client.route_info(r0).unwrap().health, RouteHealth::Degraded);

    let body10 = sim.deliver_and_ack(failover.route_id, failover.datagram.clone());
    assert_eq!(tstream_stream_id(&body10), 10);

    // The second page of each stream keeps per-stream ordering and affinity.
    let next10 = sim.seal_stream(10, 3, 1, &page_pattern(0, 1));
    let next11 = sim.seal_stream(11, 4, 1, &page_pattern(1, 1));
    assert_eq!(sim.route_of_stream(10), Some(failover.route_id));
    assert_eq!(sim.route_of_stream(11), Some(r1));
    let route10 = sim.route_of_stream(10).unwrap();
    let body10b = sim.deliver_and_ack(route10, next10);
    let body11b = sim.deliver_and_ack(r1, next11);
    assert_eq!(tstream_offset(&body10b), PAGE_LEN as u64);
    assert_eq!(tstream_offset(&body11b), PAGE_LEN as u64);
    assert_eq!(tstream_data(&body10b), page_pattern(0, 1));
    assert_eq!(tstream_data(&body11b), page_pattern(1, 1));
    assert_eq!(sim.client.path_epoch(), 0, "route failover never changes path_epoch");
    assert!(sim.client.route_epoch() > 1, "route health/failover bumps route_epoch");
}

#[test]
fn aead_transport_multipath_striping_and_route_failover() {
    let mut sim = Sim::new(multipath_config(MSIZE));
    let streams = 8usize;
    let pages = 8usize;

    let mut delivered: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
    let mut first_route = BTreeMap::new();
    for sid in 0..streams as u32 {
        let data = page_pattern(sid as usize, 0);
        let dg = sim.seal_stream(sid, (sid + 1) as u16, 0, &data);
        let route = sim.route_of_stream(sid).unwrap();
        first_route.insert(sid, route);
        let body = sim.deliver_and_ack(route, dg);
        assert_eq!(tstream_stream_id(&body), sid);
        assert_eq!(tstream_offset(&body), 0);
        assert_eq!(tstream_data(&body), data.as_slice());
        delivered.entry(sid).or_default().push(0);
    }
    let r0_count = first_route.values().filter(|r| **r == 0).count();
    let r1_count = first_route.values().filter(|r| **r == 1).count();
    assert_eq!(r0_count, 4, "round-robin spreads new streams over route 0");
    assert_eq!(r1_count, 4, "round-robin spreads new streams over route 1");
    let info = sim.client.route_infos();
    assert_eq!(info.len(), 2);
    assert_eq!(info[0].counters.sent, 4);
    assert_eq!(info[1].counters.sent, 4);

    // Drop route 0 mid-transfer.
    let epoch_before = sim.client.route_epoch();
    let path_before = sim.client.path_epoch();
    sim.fault_route(0);
    assert!(sim.client.route_epoch() > epoch_before);
    assert_eq!(sim.client.path_epoch(), path_before);

    for page in 1..pages as u64 {
        for sid in 0..streams as u32 {
            let data = page_pattern(sid as usize, page as usize);
            let dg = sim.seal_stream(sid, ((page as u16) * 16) + sid as u16 + 1, page, &data);
            let route = sim.route_of_stream(sid).unwrap();
            assert_eq!(route, 1, "failed route 0 is bypassed for affinity and new streams");
            let body = sim.deliver_and_ack(route, dg);
            assert_eq!(tstream_stream_id(&body), sid);
            assert_eq!(tstream_offset(&body), page * PAGE_LEN as u64);
            assert_eq!(tstream_data(&body), data.as_slice());
            delivered.entry(sid).or_default().push(page);
        }
    }
    for sid in 0..streams as u32 {
        assert_eq!(delivered[&sid], (0..pages as u64).collect::<Vec<_>>());
    }
    assert_eq!(sim.client.path_epoch(), path_before, "drop/failover not a rekey");
    assert_eq!(sim.client.route_info(0).unwrap().health, RouteHealth::Failed);
    assert_eq!(sim.client.route_info(0).unwrap().counters.sent, 4);
    assert!(sim.client.route_info(1).unwrap().counters.sent >= 4);
}

#[test]
fn aead_transport_multipath_one_outstanding_per_stream() {
    let mut sim = Sim::new(multipath_config(MSIZE));
    let d0 = page_pattern(0, 0);
    let d1 = page_pattern(0, 1);
    let first = sim.seal_stream(7, 1, 0, &d0);
    let route = sim.route_of_stream(7).unwrap();
    let sent_before = sim.client.route_info(route).unwrap().counters.sent;
    let retained_before = sim.client.session().retained_len();
    let body = page_body(7, 1, &d1);
    let err = sim
        .client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            2,
            [0u8; 8],
            &Exts::default(),
            &body,
            sim.now,
        )
        .expect_err("a second outstanding data frame for the same stream is refused");
    assert_eq!(err, RouteSealError::StreamBusy);
    assert_eq!(sim.client.session().retained_len(), retained_before, "no sequence consumed");
    assert_eq!(sim.client.route_info(route).unwrap().counters.sent, sent_before);

    // An independent stream may still seal concurrently on another route.
    let other = sim.seal_stream(8, 3, 0, &page_pattern(1, 0));
    let other_route = sim.route_of_stream(8).unwrap();
    assert_ne!(route, other_route);
    let _ = other;

    // Failing the stream's route does not admit a second outstanding frame.
    sim.fault_route(route);
    let err = sim
        .client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            4,
            [0u8; 8],
            &Exts::default(),
            &body,
            sim.now,
        )
        .expect_err("failover keeps the one-outstanding rule");
    assert_eq!(err, RouteSealError::StreamBusy);

    // Retire stream 7's frame via the server ACK, then the next page seals on
    // the healthy alternate route and keeps its affinity there.
    let _ = sim.deliver_and_ack(route, first);
    let next = sim.seal_stream(7, 5, 1, &d1);
    let next_route = sim.route_of_stream(7).unwrap();
    assert_eq!(next_route, other_route);
    assert!(!next.is_empty());
}

#[test]
fn aead_transport_route_failover_replays_identical_inner_packet() {
    let mut sim = Sim::new(multipath_config(MSIZE));
    let data = page_pattern(3, 0);
    let original = sim.seal_stream(33, 9, 0, &data);
    let route0 = sim.route_of_stream(33).unwrap();
    assert_eq!(route0, 0);
    let inner_before = inner_of(&original).to_vec();
    let epoch_before = sim.client.route_epoch();
    let path_before = sim.client.path_epoch();
    let header_before = outer_of(&original);

    // No explicit fault: dropping the datagram makes the P1 timer fire. The
    // timeout degrades route 0 and rebinds the retained exact inner packet to
    // a healthy alternate route with a fresh outer shim.
    sim.now += 100;
    let retransmits = sim.client.poll_routed_timers(sim.now).expect("client timers");
    assert_eq!(retransmits.len(), 1);
    let rebind = &retransmits[0];
    assert_eq!(rebind.route_id, 1);
    assert_ne!(rebind.route_id, route0);
    assert_eq!(inner_of(&rebind.datagram), inner_before.as_slice());
    assert_eq!(outer_of(&rebind.datagram).path_epoch_le, header_before.path_epoch_le);
    assert_eq!(outer_of(&rebind.datagram).lane, MeshLane::BulkPage as u8);
    assert_eq!(outer_of(&rebind.datagram).payload_len_le, header_before.payload_len_le);
    assert_eq!(sim.client.route_info(0).unwrap().health, RouteHealth::Degraded);
    assert_eq!(sim.client.route_info(0).unwrap().counters.timeout_failures, 1);
    assert_eq!(sim.client.route_info(1).unwrap().counters.retransmits, 1);
    assert!(sim.client.route_epoch() > epoch_before);
    assert_eq!(sim.client.path_epoch(), path_before);

    // The alternate endpoint authenticates the exact same inner packet.
    let (accepted, body) = sim
        .server
        .receive_routed_detailed(sim.client_eps[1], &mut rebind.datagram.clone(), sim.now)
        .expect("server accepts the rebind datagram");
    assert_eq!(accepted, Some(1));
    assert_eq!(tstream_stream_id(&body), 33);
    assert_eq!(tstream_offset(&body), 0);
    assert_eq!(tstream_data(&body), data.as_slice());

    // Bounded RTT/health counters: an explicit large sample is clamped.
    sim.client.observe_route_rtt(1, u64::MAX);
    let info = sim.client.route_info(1).unwrap();
    assert!(info.rtt_ms.unwrap() <= ROUTE_RTT_MAX_SAMPLE_MS);
    assert!(info.base_rto_ms <= 800);
    assert_eq!(sim.client.route_infos().len(), 2);
    assert_eq!(MAX_ROUTES, 4);
    let table = RouteTable::new([0u8; 16], [1u8; 16], &[]);
    assert!(table.endpoints().is_empty());
}

#[test]
fn aead_transport_path_epoch_changes_only_on_rekey() {
    let mut config = multipath_config(MSIZE);
    config.rekey_after_packets = 1;
    let mut sim = Sim::new(config);
    assert_eq!(sim.client.path_epoch(), sim.client.session().generation() as u16);
    assert_eq!(sim.client.path_epoch(), 0);

    let dg = sim.seal_stream(1, 1, 0, &page_pattern(0, 0));
    assert_eq!(outer_of(&dg).path_epoch_le, 0u16.to_le_bytes());
    let path0 = sim.client.path_epoch();

    // Endpoint admission on a separate peer bumps only route_epoch.
    {
        let (c, s) = session_pair(multipath_config(MSIZE));
        let client_node = [0x11; 16];
        let server_node = [0x22; 16];
        let mut client =
            MeshPeer::with_routes(client_node, server_node, &[endpoint(2, 1, 5001)], c);
        let mut server =
            MeshPeer::with_routes(server_node, client_node, &[endpoint(1, 1, 4001)], s);
        let mut control = client
            .seal(MeshLane::Control, wire::TVERSION, 1, [0u8; 8], &Exts::default(), b"x", 0)
            .expect("control seals");
        let route_epoch0 = server.route_epoch();
        let path_before = server.path_epoch();
        let _ = server.receive(endpoint(1, 2, 4002), &mut control, 0).expect("authenticated");
        assert_eq!(server.route_count(), 2);
        assert!(server.route_epoch() > route_epoch0);
        assert_eq!(server.path_epoch(), path_before);
        assert_eq!(server.path_epoch(), 0);
    }

    // Route health transitions and failover never change path_epoch.
    let route_epoch0 = sim.client.route_epoch();
    sim.fault_route(0);
    sim.now += 100;
    let retransmits = sim.client.poll_routed_timers(sim.now).expect("timers");
    assert!(!retransmits.is_empty());
    let routed = &retransmits[0];
    assert_eq!(outer_of(&routed.datagram).path_epoch_le, 0u16.to_le_bytes());
    assert_eq!(sim.client.path_epoch(), path0);
    assert!(sim.client.route_epoch() > route_epoch0);
    let route = routed.route_id;
    let datagram = routed.datagram.clone();
    let _ = sim.deliver_and_ack(route, datagram);
    assert_eq!(sim.client.session().retained_len(), 0);

    // Drive a real in-band re-key through both sessions; generation changes
    // 0 -> 1 and that alone moves path_epoch / path_epoch_le.
    let ce = &mut TestExchange::new(vec![second_secret()]);
    let se = &mut TestExchange::new(vec![second_secret()]);
    let now = sim.now;
    drive_rekey_exchange(sim.client.session_mut(), sim.server.session_mut(), ce, se, now);
    assert_eq!(sim.client.session().generation(), 1);
    assert_eq!(sim.server.session().generation(), 1);
    assert_eq!(sim.client.path_epoch(), 1);
    assert_eq!(sim.server.path_epoch(), 1);
    drive_markers(sim.client.session_mut(), sim.server.session_mut(), ce, se, now + 1);
    let dg = sim
        .client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            9,
            [0u8; 8],
            &Exts::default(),
            &page_body(2, 0, &page_pattern(2, 0)),
            sim.now,
        )
        .expect("post-rekey BulkPage seals");
    assert_eq!(outer_of(&dg).path_epoch_le, 1u16.to_le_bytes());
    let path_after = sim.client.path_epoch();
    sim.fault_route(1);
    assert_eq!(sim.client.path_epoch(), path_after, "failover after rekey stays at 1");
}

#[test]
fn aead_transport_multipath_respects_global_replay_and_byte_windows() {
    // Sequence distance: 48 unacknowledged frames across two routes exhaust
    // the global P1 window regardless of which route carried them.
    let mut sim = Sim::new(multipath_config(MSIZE));
    for stream_id in 0..48u32 {
        let data = page_pattern(stream_id as usize % 8, 0);
        let _ = sim.seal_stream(stream_id, stream_id as u16, 0, &data);
    }
    let infos = sim.client.route_infos();
    assert_eq!(infos.iter().map(|r| r.counters.sent).sum::<u64>(), 48);
    assert!(infos[0].counters.sent > 0 && infos[1].counters.sent > 0);
    let body = page_body(48, 0, &page_pattern(0, 0));
    let err = sim
        .client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            500,
            [0u8; 8],
            &Exts::default(),
            &body,
            sim.now,
        )
        .expect_err("the 49th unacknowledged frame exceeds the global sequence window");
    assert_eq!(err, RouteSealError::Backpressure);
    assert_eq!(sim.client.session().retained_len(), 48);

    // Replay across routes: a re-wrapped identical inner packet on the other
    // route is refused by the global lane replay window, not admitted as a
    // duplicate or a new route.
    let mut replay_sim = Sim::new(multipath_config(MSIZE));
    let first = replay_sim.seal_stream(100, 1, 0, &page_pattern(0, 0));
    let route = replay_sim.route_of_stream(100).unwrap();
    assert_eq!(route, 0);
    let mut first_buf = first.clone();
    let (accepted, _) = replay_sim
        .server
        .receive_routed_detailed(replay_sim.client_eps[0], &mut first_buf, replay_sim.now)
        .expect("first delivery authenticates");
    assert_eq!(accepted, Some(0));
    let rx_before = replay_sim.server.route_info(0).unwrap().counters.received;
    let server_routes_before = replay_sim.server.route_count();
    let inner = inner_of(&first).to_vec();
    let rewrapped = replay_sim
        .client
        .route_table()
        .wrap(1, MeshLane::BulkPage, 0, &inner)
        .expect("fresh outer shim");
    let mut replay = rewrapped;
    let err = replay_sim
        .server
        .receive_routed_detailed(replay_sim.client_eps[1], &mut replay, replay_sim.now)
        .expect_err("the global replay window refuses the duplicate inner sequence");
    match err {
        MeshRouteError::Ingress(reject) => {
            assert!(reject.duplicate || reject.stage == IngressStage::Replay)
        }
        other => panic!("expected an ingress replay rejection, got {other:?}"),
    }
    assert_eq!(replay_sim.server.route_count(), server_routes_before);
    assert_eq!(replay_sim.server.route_info(0).unwrap().counters.received, rx_before);
    assert!(!replay_sim.server.is_closed());

    // Retained-byte backpressure is global across routes: each route only
    // carries one of the two accepted frames, and the third frame fails on
    // either route before sealing.
    let mut config = multipath_config(MSIZE);
    config.max_retained_bytes = 10_000;
    let (client_session, server_session) = session_pair(config);
    let client_node = [0x11; 16];
    let server_node = [0x22; 16];
    let client_eps = [endpoint(1, 1, 4001), endpoint(1, 2, 4002)];
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let mut client =
        MeshPeer::with_routes(client_node, server_node, &server_eps, client_session);
    let mut server =
        MeshPeer::with_routes(server_node, client_node, &client_eps, server_session);
    for stream_id in 0..2u32 {
        let body = page_body(stream_id, 0, &page_pattern(stream_id as usize, 0));
        let dg = client
            .try_seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                stream_id as u16 + 1,
                [0u8; 8],
                &Exts::default(),
                &body,
                0,
            )
            .expect("within the global retained-byte budget");
        let route = client.affinity_route(AffinityKey::Stream(stream_id)).unwrap();
        let _ = dg;
        assert!(route < 2);
    }
    assert_eq!(client.session().retained_len(), 2);
    assert!(client.session().retained_bytes() <= 10_000);
    let body = page_body(2, 0, &page_pattern(2, 0));
    let err = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            3,
            [0u8; 8],
            &Exts::default(),
            &body,
            0,
        )
        .expect_err("third retained frame exceeds the global byte ceiling");
    assert_eq!(err, RouteSealError::Backpressure);
    // Even after route 0 is failed, the global budget still applies on route 1.
    let _ = client.mark_route_failed(0);
    let err = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            4,
            [0u8; 8],
            &Exts::default(),
            &body,
            0,
        )
        .expect_err("failover does not reset the global byte window");
    assert_eq!(err, RouteSealError::Backpressure);
    let _ = server.session_mut();
}

// ---------------------------------------------------------------------------
// Re-key driving helper (mirrors the P1 host pin's exchange pump)
// ---------------------------------------------------------------------------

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
        let (tag, msg) = open_control(client, &request[0], now);
        client
            .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
            .expect("client starts exchange")
    };
    let (tag, msg) = open_control(server, &started[0], now);
    let rauth = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rauth");
    let (tag, msg) = open_control(client, &rauth[0], now);
    let twrite = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client sends Twrite");
    let (tag, msg) = open_control(server, &twrite[0], now);
    let rwrite = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rwrite");
    let (tag, msg) = open_control(client, &rwrite[0], now);
    let tread = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client sends Tread");
    let (tag, msg) = open_control(server, &tread[0], now);
    let rread = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server answers Rread");
    let (tag, msg) = open_control(client, &rread[0], now);
    let done = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client derives candidate keys");
    assert!(done.is_empty());
}

fn drive_markers(
    client: &mut Session,
    server: &mut Session,
    ce: &mut TestExchange,
    se: &mut TestExchange,
    now: u64,
) {
    let mut marker = Vec::new();
    for _ in 0..4 {
        let packets = client.rekey_step(ce, None, now).expect("client marker step");
        if !packets.is_empty() {
            marker = packets;
            break;
        }
    }
    assert_eq!(marker.len(), 1, "client emits its generation marker");
    let (tag, msg) = open_control(server, &marker[0], now);
    let ack = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server accepts client marker");
    assert_eq!(ack.len(), 1);
    let (tag, msg) = open_control(client, &ack[0], now);
    let more = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client accepts marker ack");
    assert!(more.is_empty());
    let mut marker = Vec::new();
    for _ in 0..4 {
        let packets = server.rekey_step(se, None, now).expect("server marker step");
        if !packets.is_empty() {
            marker = packets;
            break;
        }
    }
    assert_eq!(marker.len(), 1, "server emits its generation marker");
    let (tag, msg) = open_control(client, &marker[0], now);
    let ack = client
        .rekey_step(ce, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("client accepts server marker");
    assert_eq!(ack.len(), 1);
    let (tag, msg) = open_control(server, &ack[0], now);
    let more = server
        .rekey_step(se, Some(RekeyIncoming { tag, message: &msg }), now)
        .expect("server accepts server marker ack");
    assert!(more.is_empty());
}

// ---------------------------------------------------------------------------
// P2 main integration gate + P2.7 concurrent fixtures
// ---------------------------------------------------------------------------

#[test]
fn aead_p2_route_health_updates_mesh_replica_health_without_reclaim() {
    let replica = 99u32;
    assert!(port::mesh::sync_route_health(replica, RouteHealth::Healthy));
    assert!(port::mesh::healthy_contains(replica));
    assert!(port::mesh::sync_route_health(replica, RouteHealth::Degraded));
    assert!(!port::mesh::healthy_contains(replica));
    assert!(!port::mesh::sync_route_health(replica, RouteHealth::Failed));
    assert!(!port::mesh::healthy_contains(replica));
    assert!(port::mesh::sync_route_health(replica, RouteHealth::Healthy));
    assert!(port::mesh::healthy_contains(replica));
}

#[test]
fn aead_p2_concurrent_client_and_exportfs_fixtures() {
    use common::aead_link::{
        connect_exportfs_p2, multipath_config as fixture_config,
        run_concurrent_client_processes, P2ConcurrentExportfs,
    };

    // Multiple independent exportfs connections can be constructed up front.
    let pool = P2ConcurrentExportfs::new(2, fixture_config(MSIZE));
    assert_eq!(pool.connections.len(), 2);

    // Each concurrent client process owns an independent session and drives
    // real independent Tstream traffic through a real exportfs server.
    let results = run_concurrent_client_processes(4, |idx| {
        let mut conn = connect_exportfs_p2(fixture_config(MSIZE));
        let path = conn.vfs.add_file(format!("c{idx}").as_bytes());
        let stream_id = idx as u32 + 1;
        let open = open_body(path.to_le_bytes(), stream_id);
        let mut open_packet = conn
            .client
            .seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                (idx * 10 + 1) as u16,
                [0u8; 8],
                &Exts::default(),
                &open,
                0,
            )
            .expect("open seals");
        let _ = conn
            .server
            .handle_packet(&mut open_packet, &mut conn.vfs, 0, &mut conn.factotum)
            .expect("server handles open");
        let data = page_pattern(idx, 0);
        let body = page_body_with_handle(path.to_le_bytes(), stream_id, 0, &data);
        let mut data_packet = conn
            .client
            .seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                (idx * 10 + 2) as u16,
                [0u8; 8],
                &Exts::default(),
                &body,
                0,
            )
            .expect("data seals");
        let _ = conn
            .server
            .handle_packet(&mut data_packet, &mut conn.vfs, 0, &mut conn.factotum)
            .expect("server handles data");
        assert_eq!(conn.vfs.bytes(path), data.as_slice());
        assert_eq!(conn.vfs.writes().len(), 1);
        (idx, path, conn.vfs.bytes(path).len())
    });
    assert_eq!(results.len(), 4);
    for (idx, path, len) in results {
        assert_eq!(len, PAGE_LEN);
        assert!(path >= 2);
        assert!(idx < 4);
    }
}

#[test]
fn aead_p2_main_integration_multipath_eight_streams() {
    use common::aead_link::connect_exportfs_p2;
    let config = multipath_config(MSIZE);
    let common::aead_link::P2ExportfsConnection {
        client: client_session,
        server: mut server_session,
        mut factotum,
        mut vfs,
    } = connect_exportfs_p2(config);
    let client_node = [0x11; 16];
    let server_node = [0x22; 16];
    let client_eps = [endpoint(1, 1, 4001), endpoint(1, 2, 4002)];
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let mut client =
        MeshPeer::with_routes(client_node, server_node, &server_eps, client_session);
    assert!(server_session.enable_multipath_routes(server_node, client_node, &client_eps));
    let file_paths: Vec<u64> = (0..8)
        .map(|i| vfs.add_file(format!("stream{i}").as_bytes()))
        .collect();
    let mut now = 0u64;
    let mut drop_route0 = false;

    // Deliver a server reply, failing it over from route 0 when route 0 is
    // dropped. Returns the reply datagram opened by the client (if any).
    let deliver_replies =
        |replies: Vec<port::mesh_route::RoutedDatagram>,
         server_session: &mut ExportSession,
         client: &mut MeshPeer,
         now: &mut u64,
         drop_route0: bool| {
            for reply in replies {
                let mut datagram = reply.datagram;
                if reply.route_id == 0 {
                    // Metadata ACKs stay on route 0; BulkPage replies need
                    // failover. Identify BulkPage by retention/route record:
                    // here a BulkPage reply is the only one whose outer lane
                    // is BulkPage.
                    let lane = outer_of(&datagram).lane;
                    if lane == MeshLane::BulkPage as u8 && drop_route0 {
                        *now += 100;
                        let retransmits =
                            server_session.poll_routed_reliability(*now).expect("server timers");
                        for retry in retransmits {
                            let mut retry_buf = retry.datagram;
                            if retry.route_id == 0 || outer_of(&retry_buf).lane != MeshLane::BulkPage as u8 {
                                continue;
                            }
                            let _ = client.receive_routed_detailed(
                                server_eps[retry.route_id as usize],
                                &mut retry_buf,
                                *now,
                            );
                        }
                        continue;
                    }
                }
                let _ = client.receive_routed_detailed(
                    server_eps[reply.route_id as usize],
                    &mut datagram,
                    *now,
                );
            }
        };

    // Open eight independent write streams, one per file.
    for (idx, stream_id) in (1..=8u32).enumerate() {
        let body = open_body(file_paths[idx].to_le_bytes(), stream_id);
        let mut dg = client
            .try_seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                (stream_id * 10) as u16,
                [0u8; 8],
                &Exts::default(),
                &body,
                now,
            )
            .expect("stream open seals");
        let route = client.affinity_route(AffinityKey::Stream(stream_id)).unwrap();
        let replies = server_session
            .handle_routed_packet(
                client_eps[route as usize],
                &mut dg,
                &mut vfs,
                now,
                &mut factotum,
            )
            .expect("server handles routed open");
        deliver_replies(replies, &mut server_session, &mut client, &mut now, drop_route0);
    }

    let mut ordered: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
    let mut failover_seen = false;
    let path_epoch = client.path_epoch();
    let mut replayed_once = false;

    for page in 0..8u64 {
        if page == 3 {
            drop_route0 = true;
        }
        for (idx, stream_id) in (1..=8u32).enumerate() {
            let data = page_pattern(idx, page as usize);
            let body = page_body_with_handle(
                file_paths[idx].to_le_bytes(),
                stream_id,
                page,
                &data,
            );
            let tag = (((page * 100 + stream_id as u64) & 0x7fff) as u16) + 1;
            let mut dg = client
                .try_seal_lane(
                    MeshLane::BulkPage,
                    wire::TSTREAM,
                    tag,
                    [0u8; 8],
                    &Exts::default(),
                    &body,
                    now,
                )
                .expect("page seals within per-stream window");
            let mut route = client.affinity_route(AffinityKey::Stream(stream_id)).unwrap();
            let mut replies = Vec::new();
            if drop_route0 && route == 0 {
                // Drop route 0 mid-transfer; its timeout must rebind the
                // exact inner packet to route 1.
                let dropped_inner = inner_of(&dg).to_vec();
                now += 100;
                let retransmits = client.poll_routed_timers(now).expect("client timers");
                assert!(!retransmits.is_empty());
                let mut delivered = false;
                for r in retransmits {
                    if r.route_id == 0 {
                        continue;
                    }
                    assert_eq!(inner_of(&r.datagram), dropped_inner, "exact inner retransmit");
                    let mut rb = r.datagram;
                    replies = server_session
                        .handle_routed_packet(
                            client_eps[r.route_id as usize],
                            &mut rb,
                            &mut vfs,
                            now,
                            &mut factotum,
                        )
                        .expect("server handles failover frame");
                    route = r.route_id;
                    delivered = true;
                    failover_seen = true;
                }
                assert!(delivered, "dropped frame rebinds to a healthy route");
            } else {
                replies = server_session
                    .handle_routed_packet(
                        client_eps[route as usize],
                        &mut dg,
                        &mut vfs,
                        now,
                        &mut factotum,
                    )
                    .expect("server handles routed page");
            }
            if !replayed_once {
                replayed_once = true;
                // A duplicate replay of the same inner packet on the alternate
                // route must not redispatch to the VFS.
                let inner = inner_of(&dg).to_vec();
                let duplicate = client
                    .route_table()
                    .wrap(1, MeshLane::BulkPage, client.path_epoch(), &inner)
                    .expect("duplicate outer shim");
                let mut dup = duplicate;
                let dup_replies = server_session
                    .handle_routed_packet(
                        client_eps[1],
                        &mut dup,
                        &mut vfs,
                        now,
                        &mut factotum,
                    )
                    .expect("duplicate is dropped without error");
                assert!(dup_replies.is_empty(), "duplicate replay has no VFS reply");
            }
            deliver_replies(replies, &mut server_session, &mut client, &mut now, drop_route0);
            ordered.entry(stream_id).or_default().push(page);
            now += 1;
        }
    }
    assert!(failover_seen, "route 0 was actually dropped mid-transfer");
    assert_eq!(client.path_epoch(), path_epoch);
    for (idx, stream_id) in (1..=8u32).enumerate() {
        assert_eq!(ordered[&stream_id], (0..8).collect::<Vec<_>>());
        let expected: Vec<u8> = (0..8).flat_map(|p| page_pattern(idx, p)).collect();
        assert_eq!(vfs.bytes(file_paths[idx]), expected.as_slice());
    }
    assert_eq!(vfs.writes().len(), 64, "each page written to the VFS exactly once");
    let writes = vfs.writes().to_vec();
    for path in &file_paths {
        let mut offsets: Vec<u64> =
            writes.iter().filter(|(p, _, _)| p == path).map(|(_, o, _)| *o).collect();
        offsets.sort_unstable();
        assert_eq!(offsets, (0..8).map(|p| p * PAGE_LEN as u64).collect::<Vec<_>>());
    }
}
