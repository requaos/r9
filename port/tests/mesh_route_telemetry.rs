//! M3.1 authenticated route/session telemetry: RX/TX bytes, RTT, exact
//! inflight retirement, authenticated deadline-drop separation, and bounded
//! snapshot hooks.

mod common;

use common::aead_link::session_with_config;
use crypto::key::Key;
use crypto::lane::MeshLane;
use port::chan::ingress::IngressStage;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::MESH_ROUTE_HDR_LEN;
use port::features::{FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_SACK_NACK};
use port::mesh_route::{Endpoint, MeshPeer, RouteHealth};

fn secret() -> Key {
    Key::from_bytes([0x5a; 32])
}

fn reliable_config() -> TransportConfig {
    let mut config = TransportConfig::datagram(8192);
    config.features = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK;
    config
}

fn multipath_config() -> TransportConfig {
    let mut config = reliable_config();
    config.features |= FEAT_MULTIPATH;
    config
}

fn pair(config: TransportConfig) -> (Session, Session) {
    (
        session_with_config(Role::Client, secret(), config),
        session_with_config(Role::Server, secret(), config),
    )
}

fn bulk_body(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(
        &Msg::Rstream { stream_id: 7, chunk_seq: 1, data: data.to_vec() },
        &mut out,
    )
    .expect("bulk body encodes");
    out
}

fn seal_bulk(session: &mut Session, data: &[u8], tag: u16, now: u64) -> Vec<u8> {
    session
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            tag,
            [0u8; 8],
            &Exts::default(),
            &bulk_body(data),
            now,
        )
        .expect("bulk seals")
}

fn deliver(session: &mut Session, lane: MeshLane, packet: &[u8], now: u64) -> Vec<u8> {
    deliver_raw(session, lane, packet, now).expect("deliver succeeds")
}

fn deliver_raw(
    session: &mut Session,
    lane: MeshLane,
    packet: &[u8],
    now: u64,
) -> Result<Vec<u8>, port::chan::ingress::IngressReject> {
    let mut buf = packet.to_vec();
    let unverified = Unverified::new(&mut buf, session.msize()).expect("bounded packet");
    session
        .open_lane_lossy_detailed(lane, unverified, now, true)
        .map(|verified| verified.body().to_vec())
}

fn endpoint(last: u8, port: u16) -> Endpoint {
    let mut addr = [0u8; 16];
    addr[10] = 0xff;
    addr[11] = 0xff;
    addr[12] = 10;
    addr[14] = 0;
    addr[15] = last;
    Endpoint::new(addr, port)
}

#[test]
fn authenticated_session_telemetry_counts_rx_tx_rtt_and_retires_inflight() {
    let (mut client, mut server) = pair(reliable_config());
    let mut client_tx = seal_bulk(&mut client, b"telemetry", 0x10, 100);
    let packet_len = client_tx.len();

    let before = client.telemetry_snapshot(100);
    assert_eq!(before.total_tx_bytes, packet_len as u64);
    assert_eq!(before.inflight_bytes, packet_len as u32);
    assert_eq!(before.auth_drops_total, 0);
    assert_eq!(before.security_rejects_total, 0);

    deliver(&mut server, MeshLane::BulkPage, &client_tx, 110);
    let server_before_ack = server.telemetry_snapshot(110);
    assert_eq!(server_before_ack.total_rx_bytes, packet_len as u64);
    assert_eq!(server_before_ack.inflight_bytes, 0);
    assert_eq!(server_before_ack.security_rejects_total, 0);

    let acks = server.poll_timers(115).expect("ACK timer scan");
    let ack = acks.first().expect("standalone ACK emitted");
    let ack_len = ack.len();
    let server_after_ack = server.telemetry_snapshot(115);
    assert_eq!(server_after_ack.total_tx_bytes, ack_len as u64);

    deliver(&mut client, MeshLane::Metadata, ack, 150);
    let after = client.telemetry_snapshot(150);
    assert_eq!(after.total_tx_bytes, packet_len as u64);
    assert_eq!(after.total_rx_bytes, ack_len as u64);
    assert_eq!(after.inflight_bytes, 0, "ACK retires tracked inflight exactly once");
    assert_eq!(after.srtt_us, 50_000, "ACK RTT sample reaches the ring in us");
    assert_eq!(after.rttvar_us, 25_000);
    assert_eq!(after.auth_drops_total, 0);
    assert_eq!(after.security_rejects_total, 0);
    assert_eq!(client.retained_len(), 0);
    let _ = &mut client_tx;
}

#[test]
fn expired_authenticated_deadline_is_drop_while_forgery_is_security_reject() {
    let (mut client, mut server) = pair(reliable_config());
    let body = bulk_body(b"late");
    let expired = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::RSTREAM,
            0x20,
            [0u8; 8],
            &Exts { deadline: Some(0), ..Exts::default() },
            &body,
            0,
        )
        .expect("expired-deadline frame seals");
    let reject = deliver_raw(&mut server, MeshLane::BulkPage, &expired, 5)
        .expect_err("expired deadline is refused");
    assert_eq!(reject.stage, IngressStage::Extensions);
    assert!(reject.deadline_expired);
    let after_expiry = server.telemetry_snapshot(5);
    assert_eq!(after_expiry.auth_drops_total, 1);
    assert_eq!(after_expiry.recent_auth_drops, 1);
    assert_eq!(after_expiry.security_rejects_total, 0);
    assert_eq!(after_expiry.total_rx_bytes, 0, "expired frame is not counted as RX");

    let mut forged = seal_bulk(&mut client, b"forged", 0x21, 0);
    let last = forged.len() - 1;
    forged[last] ^= 0x80;
    let reject = deliver_raw(&mut server, MeshLane::BulkPage, &forged, 6)
        .expect_err("forged payload MAC is refused");
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    let after_forgery = server.telemetry_snapshot(6);
    assert_eq!(after_forgery.auth_drops_total, 1, "forgery never counts as a drop");
    assert_eq!(after_forgery.recent_auth_drops, 1);
    assert_eq!(after_forgery.security_rejects_total, 1);
    assert_eq!(after_forgery.total_rx_bytes, 0);
}

#[test]
fn timeout_retransmission_records_drop_without_doubling_inflight() {
    let (mut client, _server) = pair(reliable_config());
    let packet = seal_bulk(&mut client, b"retry", 0x30, 0);
    let packet_len = packet.len();

    let retransmit = client.poll_timers(100).expect("timeout scan");
    assert_eq!(retransmit.len(), 1);
    assert_eq!(retransmit[0], packet, "retransmission is the exact sealed frame");
    let snap = client.telemetry_snapshot(100);
    assert_eq!(snap.total_tx_bytes, (packet_len * 2) as u64);
    assert_eq!(snap.inflight_bytes, packet_len as u32, "retransmit does not double inflight");
    assert_eq!(snap.auth_drops_total, 1);
    assert_eq!(snap.recent_auth_drops, 1);
    assert_eq!(snap.security_rejects_total, 0);

    client.teardown();
    let cleared = client.telemetry_snapshot(100);
    assert_eq!(cleared.inflight_bytes, 0, "teardown retires retained inflight once");
    assert_eq!(cleared.auth_drops_total, 1);
}

#[test]
fn mesh_peer_telemetry_tracks_inner_bytes_route_timeout_and_security_rejects() {
    let (client_session, server_session) = pair(multipath_config());
    let client_node = [0x11; 16];
    let server_node = [0x22; 16];
    let mut client = MeshPeer::new(client_node, server_node, endpoint(1, 9001), client_session);
    let mut server = MeshPeer::new(server_node, client_node, endpoint(2, 9002), server_session);

    let mut encoded = Vec::new();
    msg::encode_body(
        &Msg::Tstream {
            fid_handle: [0u8; 8],
            stream_id: 9,
            flags: msg::STREAM_DATA,
            offset: 0,
            count: 3,
            data: b"abc".to_vec(),
        },
        &mut encoded,
    )
    .expect("stream body encodes");
    let datagram = client
        .seal(MeshLane::BulkPage, wire::TSTREAM, 0x40, [0u8; 8], &Exts::default(), &encoded, 0)
        .expect("routed bulk seals");
    let inner_len = datagram.len() - MESH_ROUTE_HDR_LEN;
    let snap = client.telemetry_snapshot(0);
    assert_eq!(snap.total_tx_bytes, inner_len as u64);
    assert_eq!(snap.inflight_bytes, inner_len as u32);

    let mut routed = datagram.clone();
    let body_out = server
        .receive(endpoint(1, 9001), &mut routed, 10)
        .expect("authenticated routed packet opens");
    assert_eq!(body_out.len(), encoded.len());
    let server_snap = server.telemetry_snapshot(10);
    assert_eq!(server_snap.total_rx_bytes, inner_len as u64);
    assert_eq!(server_snap.security_rejects_total, 0);
    assert_eq!(server_snap.auth_drops_total, 0);

    let mut forged = datagram;
    forged[0] ^= 0x01;
    assert!(server.receive_detailed(endpoint(1, 9001), &mut forged, 11).is_err());
    let rejected = server.telemetry_snapshot(11);
    assert_eq!(rejected.security_rejects_total, 1);
    assert_eq!(rejected.auth_drops_total, 0);
    assert_eq!(rejected.total_rx_bytes, inner_len as u64);

    let timers = client.poll_routed_timers(100).expect("routed timeout scan");
    assert_eq!(timers.len(), 1);
    let after_timeout = client.telemetry_snapshot(100);
    assert_eq!(after_timeout.auth_drops_total, 1);
    assert_eq!(after_timeout.recent_auth_drops, 1);
    assert_eq!(after_timeout.total_tx_bytes, (inner_len * 2) as u64);
    assert_eq!(after_timeout.inflight_bytes, inner_len as u32);
    let route = client.route_info(0).expect("primary route");
    assert_eq!(route.health, RouteHealth::Degraded);
    assert_eq!(route.counters.timeout_failures, 1);
}

#[test]
fn route_timeout_health_propagates_to_union_soft_bypass() {
    let layer = port::union::UnionLayer::new(b"mesh", 4, false, true);
    assert_eq!(layer.route_health(), RouteHealth::Healthy);
    assert!(layer.apply_route_health(RouteHealth::Degraded));
    assert!(layer.is_degraded());
    assert_eq!(layer.route_health(), RouteHealth::Degraded);
    assert!(layer.apply_route_health(RouteHealth::Healthy));
    assert!(!layer.is_degraded());
    assert_eq!(layer.route_health(), RouteHealth::Healthy);
}
