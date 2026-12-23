//! mesh_route — the authenticated UDP mesh-overlay endpoint table
//! (`MeshRouteHeader`, RFC §4.1).
//!
//! One [`MeshPeer`] owns an established [`Session`] and its current
//! `(address, port)` endpoint.  Incoming datagrams carry the 40-byte
//! cleartext route shim; the sealed payload is opened with the session's
//! two-stage MAC verification (`Session::open_lane`: Header MAC first,
//! then Payload MAC).  Only a datagram that passes **both** stages may
//! move the peer's endpoint, and a move bumps `path_epoch_le`; a forged or
//! tampered source address changes nothing.
//!
//! `#[forbid(unsafe_code)]`.

use alloc::vec::Vec;

use crypto::lane::MeshLane;

use crate::chan::ingress::{IngressReject, IngressStage};
use crate::chan::transport::{Closed, Session};
use crate::chan::tlv::Exts;
use crate::chan::MESH_ROUTE_HDR_LEN;
use crate::chan::wire::{MeshRouteHeader, Unverified};
use crate::Result;

/// Why a mesh datagram was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshRouteError {
    /// The outer route shim or datagram framing was invalid.
    Route(&'static str),
    /// The sealed inner packet failed transport ingress at a detailed stage.
    Ingress(IngressReject),
}

/// One peer's UDP endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The native IPv6 or IPv4-mapped IPv6 address.
    pub addr: [u8; 16],
    /// The UDP source/destination port.
    pub port: u16,
}

impl Endpoint {
    /// A new endpoint.
    pub fn new(addr: [u8; 16], port: u16) -> Endpoint {
        Endpoint { addr, port }
    }
}

/// One authenticated overlay peer.
pub struct MeshPeer {
    local_node: [u8; 16],
    peer_node: [u8; 16],
    endpoint: Endpoint,
    path_epoch: u16,
    session: Session,
    msize: u32,
    last_reject: Option<IngressReject>,
}

impl MeshPeer {
    /// Build a peer around an established session.
    pub fn new(
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoint: Endpoint,
        session: Session,
    ) -> MeshPeer {
        let msize = session.msize();
        MeshPeer {
            local_node,
            peer_node,
            endpoint,
            path_epoch: 1,
            session,
            msize,
            last_reject: None,
        }
    }

    /// The current endpoint.
    pub fn endpoint(&self) -> Endpoint {
        self.endpoint
    }

    /// The current route generation written into outgoing headers.
    pub fn path_epoch(&self) -> u16 {
        self.path_epoch
    }

    /// Whether the peer's session has closed.
    pub fn is_closed(&self) -> bool {
        self.session.is_closed()
    }

    /// The most recent inner-packet ingress rejection observed by this peer.
    pub fn last_reject(&self) -> Option<IngressReject> {
        self.last_reject
    }

    /// Open one inbound datagram: parse/validate the route shim, then run
    /// the session's Stage-1 Header MAC and Stage-2 Payload MAC.  On a
    /// successful authenticated source change, adopt the endpoint and bump
    /// `path_epoch`.
    pub fn receive(&mut self, src: Endpoint, datagram: &mut [u8], now: u64) -> Result<Vec<u8>> {
        self.receive_detailed(src, datagram, now).map_err(|error| match error {
            MeshRouteError::Route(message) => message,
            MeshRouteError::Ingress(_) => "mesh_route: sealed payload failed authentication",
        })
    }

    /// [`Self::receive`] with the structured ingress rejection preserved.
    ///
    /// A failed authentication never moves the endpoint or bumps `path_epoch`,
    /// and the rejected inner packet is reported through the session's lossy
    /// detailed ingress without tearing the session down.
    pub fn receive_detailed(
        &mut self,
        src: Endpoint,
        datagram: &mut [u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, MeshRouteError> {
        if datagram.len() < MESH_ROUTE_HDR_LEN {
            return Err(MeshRouteError::Route("mesh_route: truncated datagram"));
        }
        let route = MeshRouteHeader::from_bytes(datagram).map_err(MeshRouteError::Route)?;
        if route.dst_node != self.local_node {
            return Err(MeshRouteError::Route("mesh_route: not this node's datagram"));
        }
        if route.src_node != self.peer_node {
            return Err(MeshRouteError::Route("mesh_route: not this peer's datagram"));
        }
        let payload_len = u32::from_le_bytes(route.payload_len_le) as usize;
        if MESH_ROUTE_HDR_LEN.checked_add(payload_len) != Some(datagram.len()) {
            return Err(MeshRouteError::Route(
                "mesh_route: route length disagrees with the datagram",
            ));
        }
        let lane = MeshLane::from_u8(route.lane)
            .ok_or(MeshRouteError::Route("mesh_route: bad lane"))?;
        let inner = &mut datagram[MESH_ROUTE_HDR_LEN..];
        let sequence = crate::chan::ingress::attempted_sequence(inner, self.msize);
        let packet = match Unverified::new(inner, self.msize) {
            Ok(packet) => packet,
            Err(_) => {
                let reject = ingress_reject(lane, sequence, self.session.recv_generation());
                self.last_reject = Some(reject);
                return Err(MeshRouteError::Ingress(reject));
            }
        };
        let verified = match self
            .session
            .open_lane_lossy_detailed(lane, packet, now, true)
        {
            Ok(verified) => verified,
            Err(reject) => {
                self.last_reject = Some(reject);
                return Err(MeshRouteError::Ingress(reject));
            }
        };
        let body = verified.body().to_vec();
        if src != self.endpoint {
            self.endpoint = src;
            self.path_epoch = self.path_epoch.wrapping_add(1).max(1);
        }
        Ok(body)
    }

    /// Drive P1 reliability timers and wrap each returned exact inner packet
    /// in a fresh outer route shim (the outer shim is not retained).
    pub fn poll_timers(&mut self, now: u64) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        let inner = self.session.poll_timers(now)?;
        let mut out = Vec::with_capacity(inner.len());
        for sealed in inner {
            let mut datagram = Vec::with_capacity(MESH_ROUTE_HDR_LEN + sealed.len());
            let route = MeshRouteHeader {
                dst_node: self.peer_node,
                src_node: self.local_node,
                payload_len_le: (sealed.len() as u32).to_le_bytes(),
                path_epoch_le: self.path_epoch.to_le_bytes(),
                lane: match sealed.get(4) {
                    Some(&crate::chan::wire::TACK | &crate::chan::wire::RACK) => {
                        MeshLane::Metadata as u8
                    }
                    _ => MeshLane::BulkPage as u8,
                },
                hop_limit: 64,
            };
            datagram.extend_from_slice(&route.to_bytes());
            datagram.extend_from_slice(&sealed);
            out.push(datagram);
        }
        Ok(out)
    }

    /// Seal one outgoing message and prepend the route shim with the
    /// current `path_epoch`.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> Result<Vec<u8>> {
        let sealed = self
            .session
            .seal_lane(lane, typ, tag, fid_handle, exts, body, now)
            .map_err(|_| "mesh_route: session is closed")?;
        let mut out = Vec::with_capacity(MESH_ROUTE_HDR_LEN + sealed.len());
        let route = MeshRouteHeader {
            dst_node: self.peer_node,
            src_node: self.local_node,
            payload_len_le: (sealed.len() as u32).to_le_bytes(),
            path_epoch_le: self.path_epoch.to_le_bytes(),
            lane: lane as u8,
            hop_limit: 64,
        };
        out.extend_from_slice(&route.to_bytes());
        out.extend_from_slice(&sealed);
        Ok(out)
    }
}

fn ingress_reject(lane: MeshLane, sequence: Option<u64>, generation: u32) -> IngressReject {
    let reject = IngressReject::new(IngressStage::FrameSize, generation, lane);
    match sequence {
        Some(sequence) => reject.with_sequence(sequence),
        None => reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::key::Key;
    use crypto::lane::MeshLane;
    use crate::chan::transport::{Handshake, Role, TransportConfig};
    use crate::chan::wire;

    fn pair() -> (Session, Session) {
        let cfg = TransportConfig::default();
        let mut client = Handshake::new(Role::Client, cfg);
        let mut server = Handshake::new(Role::Server, cfg);
        for (i, typ) in [wire::TVERSION, wire::RVERSION, wire::TAUTH, wire::RAUTH]
            .into_iter()
            .enumerate()
        {
            let mut frame = [0u8; 7];
            frame[4] = typ;
            frame[5..7].copy_from_slice(&(i as u16).to_le_bytes());
            client.absorb_plain(&frame);
            server.absorb_plain(&frame);
        }
        let key = Key::from_bytes([0x5a; 32]);
        (client.finish(key.clone()), server.finish(key))
    }

    fn endpoint(last: u8, port: u16) -> Endpoint {
        let mut addr = [0u8; 16];
        addr[10] = 0xff;
        addr[11] = 0xff;
        addr[12] = 10;
        addr[13] = 0;
        addr[14] = 0;
        addr[15] = last;
        Endpoint::new(addr, port)
    }

    #[test]
    fn only_a_two_stage_authenticated_source_change_roams() {
        let (client_session, server_session) = pair();
        let client_node = [0x11; 16];
        let server_node = [0x22; 16];
        let mut client = MeshPeer::new(client_node, server_node, endpoint(1, 9999), client_session);
        let mut server = MeshPeer::new(server_node, client_node, endpoint(2, 564), server_session);

        let mut first = client
            .seal(MeshLane::Control, wire::TVERSION, 1, [0; 8], &Exts::default(), b"one", 0)
            .expect("seal");
        assert_eq!(server.receive(endpoint(1, 9999), &mut first, 0).expect("open"), b"one");
        assert_eq!(server.endpoint(), endpoint(1, 9999));
        assert_eq!(server.path_epoch(), 2, "the authenticated move bumped path_epoch");

        let mut second = client
            .seal(MeshLane::Control, wire::TVERSION, 2, [0; 8], &Exts::default(), b"two", 0)
            .expect("seal");
        assert_eq!(server.receive(endpoint(3, 9999), &mut second, 0).expect("open"), b"two");
        assert_eq!(server.endpoint(), endpoint(3, 9999));
        assert_eq!(server.path_epoch(), 3);

        let mut forged = client
            .seal(MeshLane::Control, wire::TVERSION, 3, [0; 8], &Exts::default(), b"forged", 0)
            .expect("seal");
        forged[40 + 8] ^= 0x80;
        assert!(server.receive(endpoint(4, 9999), &mut forged, 0).is_err());
        assert_eq!(server.endpoint(), endpoint(3, 9999), "a failed header MAC never moves the peer");
        assert_eq!(server.path_epoch(), 3);

        let mut payload_forged = client
            .seal(MeshLane::Control, wire::TVERSION, 4, [0; 8], &Exts::default(), b"payload", 0)
            .expect("seal");
        let last = payload_forged.len() - 1;
        payload_forged[last] ^= 0x80;
        assert!(server.receive(endpoint(5, 9999), &mut payload_forged, 0).is_err());
        assert_eq!(server.endpoint(), endpoint(3, 9999), "a failed payload MAC never moves the peer");
        assert_eq!(server.path_epoch(), 3);
    }

    #[test]
    fn receive_detailed_replay_drops_without_moving_the_endpoint() {
        let (client_session, server_session) = pair();
        let client_node = [0x11; 16];
        let server_node = [0x22; 16];
        let mut client = MeshPeer::new(client_node, server_node, endpoint(1, 9999), client_session);
        let mut server = MeshPeer::new(server_node, client_node, endpoint(2, 564), server_session);

        let sealed = client
            .seal(MeshLane::Control, wire::TVERSION, 1, [0; 8], &Exts::default(), b"one", 0)
            .expect("seal");
        let mut first = sealed.clone();
        assert_eq!(server.receive(endpoint(1, 9999), &mut first, 0).expect("open"), b"one");
        let endpoint_before = server.endpoint();
        let epoch_before = server.path_epoch();

        let mut replay = sealed;
        let error = server
            .receive_detailed(endpoint(5, 9999), &mut replay, 0)
            .expect_err("a replayed datagram is dropped");
        let reject = match error {
            MeshRouteError::Ingress(reject) => reject,
            other => panic!("expected an ingress rejection, got {other:?}"),
        };
        assert_eq!(reject.stage, IngressStage::Replay);
        assert_eq!(reject.sequence, Some(0));
        assert!(reject.duplicate);
        assert!(!reject.payload_mac_failed);
        assert_eq!(server.endpoint(), endpoint_before, "a replay never moves the peer");
        assert_eq!(server.path_epoch(), epoch_before);
        assert_eq!(server.last_reject(), Some(reject));
        assert!(!server.is_closed(), "a replayed datagram does not tear the session down");
    }
}
