//! The generation-1 pumps, full duplex.
//!
//! A 9P conversation has many requests outstanding: rc blocks in a read of
//! `/mnt/term/dev/cons` while the note reader blocks on `cpunote` and a
//! window draws.  Each side therefore runs two threads, one per direction,
//! sharing the sealed mux under a lock held only to seal or open a frame;
//! each direction has one writer, so a lane's sequence numbers reach the
//! wire in order.
//!
//! * server ([`start_server_pump`]): the kernel's mount of `/mnt/term` is
//!   the 9P client on the local pipe.  Its `Tversion` is answered locally;
//!   every other request is sealed (the opening `Tattach` carrying the
//!   session's term capability) and the sealed replies are written back.
//!   A request with tag 0 is answered locally with an error: `9P2000.aead`
//!   (the kernel's `chan::wire::check_header`, r9term-proto's mux) refuses
//!   tag 0 as a correlation id, and sealing one would make the peer close
//!   the session.  The kernel's devmnt never issues it (tags run
//!   1..=0x7FFF, as Plan 9's `mntreset` reserves 0), so only a foreign 9P
//!   client on the pipe could.
//!   Every frame passes the live revocation check; a revoked session is
//!   hung up ([`Pump::hangup`]): the keys are zeroized, no frame passes
//!   again and the shell's note group gets `hangup`.
//! * client ([`start_client_pump`]): sealed requests are opened by
//!   [`ReverseTermSession`] (which enforces the term capability), handed to
//!   the local exportfs as plain 9P, and its replies are sealed back on the
//!   request's lane.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crypto::cert::CrlChecker;
use crypto::lane::MeshLane;
use r9_9p::{Msg, read_message, write_message};
use r9term_proto::handshake::ReverseTermSession;
use r9term_proto::mux::{SealedAeadMux, read_lane_frame, write_lane_frame};

use crate::gen1_bridge::{
    ActiveCapEntry, BridgeError, classify_outbound_tmsg_lane, encode_term_cap_tlv, local_rversion,
    repack_r9term_reply_for_local_pipe, verify_active_cap_entry,
};

pub type Reader = Box<dyn Read + Send>;
pub type Writer = Box<dyn Write + Send>;
/// Posts a note (`hangup`, `kill`) to the session's shell.
pub type NotePoster = Arc<dyn Fn(&str) + Send + Sync>;

/// The local answer to a request with tag 0.
pub const TAG_ZERO: &[u8] = b"tag 0 is not carried on 9P2000.aead";

/// Hangs a running pump up.
pub type Hangup = Arc<dyn Fn() + Send + Sync>;

/// The two directions of a running pump.
pub struct Pump {
    pub outbound: JoinHandle<Result<(), BridgeError>>,
    pub inbound: JoinHandle<Result<(), BridgeError>>,
    pub generation: u32,
    /// Close the sealed channel: zeroize the keys, pass no further frame,
    /// post `hangup` (the server's pump; the client's only closes).
    pub hangup: Hangup,
}

impl Pump {
    /// Wait for both directions; the first failure wins.
    pub fn join(self) -> Result<(), BridgeError> {
        let a = self.outbound.join().unwrap_or(Err(BridgeError::Closed));
        let b = self.inbound.join().unwrap_or(Err(BridgeError::Closed));
        a.and(b)
    }
}

pub(crate) fn plain_frame(opcode: u8, tag: u16, body: &[u8]) -> Result<Vec<u8>, BridgeError> {
    let total =
        u32::try_from(7 + body.len()).map_err(|_| BridgeError::Protocol("frame too long"))?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_le_bytes());
    out.push(opcode);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

struct ServerShared {
    mux: Mutex<SealedAeadMux>,
    allowed: Admit,
    note: NotePoster,
    closed: AtomicBool,
}

impl ServerShared {
    fn admit(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && (self.allowed)()
    }

    /// The first failure zeroizes the keys and posts `hangup`, once.
    fn fail(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut mux) = self.mux.lock() {
            mux.zeroize_all();
        }
        (self.note)("hangup");
    }
}

/// Start the server's pump over a cut-over mux.
#[allow(clippy::too_many_arguments)]
pub fn start_server_pump<C: CrlChecker + Send + Sync + 'static>(
    mux: SealedAeadMux,
    cap: ActiveCapEntry,
    expected_term_cap: [u8; 32],
    conn_r: Reader,
    conn_w: Writer,
    pipe_r: Reader,
    pipe_w: Writer,
    crl: Arc<C>,
    note: NotePoster,
) -> Pump {
    let allowed = Arc::new(move || verify_active_cap_entry(&*crl, &cap).is_some());
    checked_server_pump(mux, expected_term_cap, conn_r, conn_w, pipe_r, pipe_w, allowed, note)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn checked_server_pump(
    mux: SealedAeadMux,
    expected_term_cap: [u8; 32],
    mut conn_r: Reader,
    mut conn_w: Writer,
    mut pipe_r: Reader,
    pipe_w: Writer,
    allowed: Admit,
    note: NotePoster,
) -> Pump {
    let generation = mux.generation();
    let msize = mux.negotiated_msize();
    let shared = Arc::new(ServerShared {
        mux: Mutex::new(mux),
        allowed,
        note,
        closed: AtomicBool::new(false),
    });
    let hung = Arc::clone(&shared);
    let hangup: Hangup = Arc::new(move || hung.fail());
    let pipe_w = Arc::new(Mutex::new(pipe_w));

    let out_shared = Arc::clone(&shared);
    let out_pipe = Arc::clone(&pipe_w);
    let outbound = std::thread::spawn(move || {
        let result = (|| -> Result<(), BridgeError> {
            let mut tx = vec![0u8; msize as usize];
            loop {
                let Some(plain) = read_message(&mut pipe_r, msize as usize)? else {
                    return Ok(());
                };
                if plain.len() < 7 {
                    return Err(BridgeError::Protocol("short local frame"));
                }
                if let Some(reply) = local_rversion(&plain, msize) {
                    let mut w = out_pipe.lock().map_err(|_| BridgeError::Closed)?;
                    write_message(&mut *w, &reply)?;
                    continue;
                }
                if u16::from_le_bytes([plain[5], plain[6]]) == 0 {
                    let reply = Msg::Rerror { tag: 0, ename: TAG_ZERO.to_vec() }
                        .to_vec()
                        .ok_or(BridgeError::Protocol("tag 0 reply"))?;
                    let mut w = out_pipe.lock().map_err(|_| BridgeError::Closed)?;
                    write_message(&mut *w, &reply)?;
                    continue;
                }
                if !out_shared.admit() {
                    return Err(BridgeError::Revoked);
                }
                let opcode = plain[4];
                let tag = u16::from_le_bytes([plain[5], plain[6]]);
                let body = &plain[7..];
                let lane = classify_outbound_tmsg_lane(opcode, body.len());
                let (mask, tlv) = encode_term_cap_tlv(&expected_term_cap);
                let (mask, tlv) = if opcode == 104 { (mask, &tlv[..]) } else { (0, &[][..]) };
                let n = {
                    let mut mux = out_shared.mux.lock().map_err(|_| BridgeError::Closed)?;
                    let n = mux.seal(lane, opcode, tag, [0u8; 8], mask, tlv, body, &mut tx)?;
                    if mux.needs_rekey() {
                        return Err(BridgeError::RekeyRequired);
                    }
                    n
                };
                write_lane_frame(&mut conn_w, lane, &tx[..n])?;
            }
        })();
        if result.is_err() {
            out_shared.fail();
        }
        result
    });

    let in_shared = shared;
    let inbound = std::thread::spawn(move || {
        let result = (|| -> Result<(), BridgeError> {
            let mut rx = vec![0u8; msize as usize];
            loop {
                let Some((lane, n)) = read_lane_frame(&mut conn_r, &mut rx, msize)? else {
                    return Err(BridgeError::Closed);
                };
                let reply = {
                    let mut mux = in_shared.mux.lock().map_err(|_| BridgeError::Closed)?;
                    let frame = mux.open(lane, &mut rx[..n])?;
                    repack_r9term_reply_for_local_pipe(
                        frame.header.typ,
                        frame.header.tag,
                        frame.body,
                    )?
                };
                if !in_shared.admit() {
                    return Err(BridgeError::Revoked);
                }
                let mut w = pipe_w.lock().map_err(|_| BridgeError::Closed)?;
                write_message(&mut *w, &reply)?;
            }
        })();
        if result.is_err() {
            in_shared.fail();
        }
        result
    });
    Pump { outbound, inbound, generation, hangup }
}

/// Start the client's pump: sealed requests in, the local server's replies out.
pub fn start_client_pump(
    session: ReverseTermSession,
    conn_r: Reader,
    conn_w: Writer,
    local_r: Reader,
    local_w: Writer,
) -> Pump {
    relay_requests(
        session,
        conn_r,
        conn_w,
        local_r,
        local_w,
        Arc::new(|| true),
        None,
        Arc::new(|| {}),
    )
}

/// The export side of `/mnt/export`: the importer's sealed requests to the
/// local exportfs, its replies sealed back.  Every frame each way passes
/// `admit` (the live CRL); `first` is the opening attach, already given to
/// exportfs, and `closed` runs once either direction ends.
#[allow(clippy::too_many_arguments)]
pub fn start_export_pump<C: CrlChecker + Send + Sync + 'static>(
    session: ReverseTermSession,
    first: (u16, MeshLane),
    conn_r: Reader,
    conn_w: Writer,
    local_r: Reader,
    local_w: Writer,
    crl: Arc<C>,
    cap: ActiveCapEntry,
    closed: Hangup,
) -> Pump {
    let admit = Arc::new(move || verify_active_cap_entry(&*crl, &cap).is_some());
    relay_requests(session, conn_r, conn_w, local_r, local_w, admit, Some(first), closed)
}

pub(crate) type Admit = Arc<dyn Fn() -> bool + Send + Sync>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn relay_requests(
    session: ReverseTermSession,
    mut conn_r: Reader,
    mut conn_w: Writer,
    mut local_r: Reader,
    mut local_w: Writer,
    admit: Admit,
    first: Option<(u16, MeshLane)>,
    closed: Hangup,
) -> Pump {
    let generation = session.mux.generation();
    let msize = session.mux.negotiated_msize();
    let session = Arc::new(Mutex::new(session));
    let closing = Arc::clone(&session);
    let hangup: Hangup = Arc::new(move || {
        if let Ok(mut s) = closing.lock() {
            s.mux.zeroize_all();
        }
    });
    let lanes: Arc<Mutex<HashMap<u16, MeshLane>>> =
        Arc::new(Mutex::new(first.into_iter().collect()));

    let in_session = Arc::clone(&session);
    let in_lanes = Arc::clone(&lanes);
    let in_admit = Arc::clone(&admit);
    let in_closed = Arc::clone(&closed);
    let inbound = std::thread::spawn(move || {
        let result = (|| -> Result<(), BridgeError> {
            let mut rx = vec![0u8; msize as usize];
            loop {
                let Some((lane, n)) = read_lane_frame(&mut conn_r, &mut rx, msize)? else {
                    return Ok(());
                };
                let plain = {
                    let mut s = in_session.lock().map_err(|_| BridgeError::Closed)?;
                    let req = s
                        .open_inbound_request(lane, &mut rx[..n])
                        .map_err(|_| BridgeError::Protocol("sealed request refused"))?
                        .ok_or(BridgeError::Closed)?;
                    if !in_admit() {
                        return Err(BridgeError::Revoked);
                    }
                    in_lanes.lock().map_err(|_| BridgeError::Closed)?.insert(req.tag, req.lane);
                    plain_frame(req.opcode, req.tag, req.body)?
                };
                write_message(&mut local_w, &plain)?;
            }
        })();
        if let Ok(mut s) = in_session.lock() {
            s.mux.zeroize_all();
        }
        in_closed();
        result
    });

    let outbound = std::thread::spawn(move || {
        let result = (|| -> Result<(), BridgeError> {
            let mut tx = vec![0u8; msize as usize];
            loop {
                let Some(plain) = read_message(&mut local_r, msize as usize)? else {
                    return Ok(());
                };
                if plain.len() < 7 {
                    return Err(BridgeError::Protocol("short local reply"));
                }
                if !admit() {
                    return Err(BridgeError::Revoked);
                }
                let opcode = plain[4];
                let tag = u16::from_le_bytes([plain[5], plain[6]]);
                let lane = lanes
                    .lock()
                    .map_err(|_| BridgeError::Closed)?
                    .remove(&tag)
                    .unwrap_or(MeshLane::Metadata);
                let n = {
                    let mut s = session.lock().map_err(|_| BridgeError::Closed)?;
                    s.seal_outbound_reply(lane, opcode, tag, &plain[7..], &mut tx)
                        .map_err(|_| BridgeError::Protocol("reply could not be sealed"))?
                };
                write_lane_frame(&mut conn_w, lane, &tx[..n])?;
            }
        })();
        if let Ok(mut s) = session.lock() {
            s.mux.zeroize_all();
        }
        closed();
        result
    });
    Pump { outbound, inbound, generation, hangup }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::NoRevocations;
    use crypto::lane::Direction;
    use std::os::unix::net::UnixStream;

    fn plain(opcode: u8, tag: u16, body: &[u8]) -> Vec<u8> {
        plain_frame(opcode, tag, body).unwrap()
    }

    #[test]
    fn a_tag_0_request_is_answered_locally_and_the_session_lives_on() {
        let (secret, h) = ([7u8; 32], [9u8; 32]);
        let mux = |tx, rx| SealedAeadMux::bootstrap(&secret, &h, tx, rx, 65_536, false);
        let server = mux(Direction::ServerToClient, Direction::ClientToServer);
        let mut client = mux(Direction::ClientToServer, Direction::ServerToClient);
        let (net_srv, mut net_cli) = UnixStream::pair().unwrap();
        let (pipe_srv, mut pipe_mnt) = UnixStream::pair().unwrap();
        let cap = ActiveCapEntry {
            cap_token: [1; 32],
            principal_uid: 1001,
            cert_serial: 701,
            delegated_parent_serial: 0,
            delegated_parent_uid: 0,
            groups_mask: 1,
        };
        let notes = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&notes);
        let _pump = start_server_pump(
            server,
            cap,
            [2; 32],
            Box::new(net_srv.try_clone().unwrap()),
            Box::new(net_srv),
            Box::new(pipe_srv.try_clone().unwrap()),
            Box::new(pipe_srv),
            Arc::new(NoRevocations),
            Arc::new(move |n: &str| seen.lock().unwrap().push(n.to_string())),
        );

        // Tclunk(fid 3) with tag 0: refused here, nothing reaches the wire.
        write_message(&mut pipe_mnt, &plain(120, 0, &3u32.to_le_bytes())).unwrap();
        let reply = read_message(&mut pipe_mnt, 65_536).unwrap().unwrap();
        let (msg, _) = Msg::decode(&reply).unwrap();
        assert_eq!(msg, Msg::Rerror { tag: 0, ename: TAG_ZERO.to_vec() });

        // The next request, tag 1, is sealed and opens on the peer.
        write_message(&mut pipe_mnt, &plain(120, 1, &3u32.to_le_bytes())).unwrap();
        let mut buf = vec![0u8; 65_536];
        let (lane, n) = read_lane_frame(&mut net_cli, &mut buf, 65_536).unwrap().unwrap();
        let frame = client.open(lane, &mut buf[..n]).expect("a valid sealed frame");
        assert_eq!((frame.header.typ, frame.header.tag), (120, 1));
        assert!(notes.lock().unwrap().is_empty(), "the session was not hung up");

        // Sealed as it came, tag 0 would have been refused by the peer.
        let mut raw = mux(Direction::ServerToClient, Direction::ClientToServer);
        let n = raw.seal(lane, 120, 0, [0; 8], 0, &[], &3u32.to_le_bytes(), &mut buf).unwrap();
        assert_eq!(
            client.open(lane, &mut buf[..n]).err(),
            Some(r9term_proto::mux::MuxError::InvalidTag)
        );
    }
}
