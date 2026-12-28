//! Phase 2: the sealed `/mnt/cpu` attach and 1-RTT clone, ending in the
//! generation-1 cutover handed to [`crate::gen1_bridge`].

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read, Write};

use crypto::identity::Revocations;
use crypto::lane::Direction;
use meshsession::AuthenticatedClientIdentity;
use r9term_proto::mux::{MuxError, SealedAeadMux, read_lane_frame, write_lane_frame};
use zeroize::Zeroizing;

use crate::cpu_vfs::CpuVfs;
use crate::gen1_bridge::{ActiveCapEntry, verify_active_cap_entry};

const CPU_ROOT_FID: u32 = 2;
const CLONE_WORK_FID: u32 = 3;
const FID_CURRENT: u32 = 0xFFFF_FFFE;
const ORDWR: u8 = 2;

/// A refused Phase 2 exchange.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionError {
    /// The transport failed.
    Io(io::ErrorKind),
    /// A sealed frame failed.
    Mux(MuxError),
    /// The request was malformed.
    Protocol(&'static str),
    /// The peer did not prove the granted capability.
    Eperm,
    /// A live CRL check revoked the leaf or its delegating authority.
    Revoked,
    /// The allocated session id did not fit the wire grant.
    SessionId,
    /// A system resource was unavailable.
    Resource(&'static str),
}

impl From<MuxError> for SessionError {
    fn from(error: MuxError) -> Self {
        SessionError::Mux(error)
    }
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        SessionError::Io(error.kind())
    }
}

/// Everything the generation-1 bridge needs from Phase 2.
pub struct ReverseCutover<C = ActiveCapEntry> {
    pub mux: SealedAeadMux,
    pub cap: C,
    pub expected_term_cap: [u8; 32],
    pub cpu_session_id: u32,
    pub server_epoch: u16,
    pub term_msize: u32,
    pub cmd: Option<String>,
    pub dir: Option<String>,
    pub uname: String,
    pub term_cap_nonce: [u8; 16],
}

struct ZeroizedIdentity(AuthenticatedClientIdentity);

impl Drop for ZeroizedIdentity {
    fn drop(&mut self) {
        self.0.cap_token.fill(0);
        core::hint::black_box(&self.0.cap_token);
    }
}

/// The Phase 2 responder over one connected stream.
pub struct SealedCpuSession {
    inner: CloneState,
    identity: ZeroizedIdentity,
}

pub(crate) struct CloneState {
    mux: SealedAeadMux,
    h0: [u8; 32],
    session_secret: Zeroizing<[u8; 32]>,
    token: Zeroizing<[u8; 32]>,
    uid: u64,
    peer: [u8; 16],
    epoch: u16,
    uname: String,
    vfs: CpuVfs,
    root_handle: [u8; 8],
}

impl SealedCpuSession {
    /// Build the generation-0 mux and the `/mnt/cpu` namespace.
    pub fn new(
        session_secret: Zeroizing<[u8; 32]>,
        h0: [u8; 32],
        msize: u32,
        uname: String,
        identity: AuthenticatedClientIdentity,
    ) -> Self {
        let uid = identity.principal_uid;
        let peer = identity.peer_node_id.0;
        let epoch = identity.server_epoch;
        let token = Zeroizing::new(identity.cap_token);
        Self {
            inner: CloneState::new(
                session_secret,
                h0,
                msize,
                uname,
                token,
                uid,
                peer,
                epoch,
            ),
            identity: ZeroizedIdentity(identity),
        }
    }

    pub fn identity(&self) -> &AuthenticatedClientIdentity {
        &self.identity.0
    }

    pub fn mux(&self) -> &SealedAeadMux {
        &self.inner.mux
    }

    pub fn run_phase2<RW: Read + Write, R: Revocations>(
        self,
        conn: &mut RW,
        crl: &R,
        now_unix: u64,
    ) -> Result<ReverseCutover<ActiveCapEntry>, SessionError> {
        let cap = ActiveCapEntry::from(&self.identity.0);
        let check = cap.clone();
        self.inner.run(conn, now_unix, cap, || verify_active_cap_entry(crl, &check).is_some())
    }
}

impl CloneState {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        session_secret: Zeroizing<[u8; 32]>,
        h0: [u8; 32],
        msize: u32,
        uname: String,
        token: Zeroizing<[u8; 32]>,
        uid: u64,
        peer: [u8; 16],
        epoch: u16,
    ) -> Self {
        let mux = SealedAeadMux::bootstrap(
            &session_secret,
            &h0,
            Direction::ServerToClient,
            Direction::ClientToServer,
            msize,
            false,
        );
        let mut root_handle = [0u8; 8];
        root_handle[0..4].copy_from_slice(&1u32.to_le_bytes());
        root_handle[4] = 1;
        root_handle[5] = 1;
        root_handle[6..8].copy_from_slice(&epoch.to_le_bytes());
        Self {
            mux,
            h0,
            session_secret,
            token,
            uid,
            peer,
            epoch,
            uname,
            vfs: CpuVfs::new(epoch),
            root_handle,
        }
    }

    /// Run the sealed attach and clone, enforce the live CRL, and cut over.
    pub(crate) fn run<RW: Read + Write, C>(
        mut self,
        conn: &mut RW,
        now_unix: u64,
        cap: C,
        admitted: impl Fn() -> bool,
    ) -> Result<ReverseCutover<C>, SessionError> {
        let msize = self.mux.negotiated_msize();
        let mut buf = vec![0u8; msize as usize];

        let (lane, n) = read_lane_frame(conn, &mut buf, msize)?
            .ok_or(SessionError::Protocol("missing sealed Tattach"))?;
        let (tag, fid, aname, presented_cap) = {
            let frame = self.mux.open(lane, &mut buf[..n])?;
            if frame.header.typ != 104 {
                return Err(SessionError::Protocol("expected Tattach"));
            }
            let (fid, name, aname) = parse_attach(frame.body)?;
            if name != self.uname {
                return Err(SessionError::Eperm);
            }
            (frame.header.tag, fid, aname, frame.extensions.cap_token.copied())
        };
        if aname != "/mnt/cpu" && aname != "cpu" {
            return Err(SessionError::Protocol("unexpected attach aname"));
        }
        let Some(presented_cap) = presented_cap else {
            return Err(SessionError::Eperm);
        };
        if !ct_eq(&presented_cap, &*self.token) {
            return Err(SessionError::Eperm);
        }
        let _ = fid;

        let mut attach_reply = [0u8; 21];
        attach_reply[0] = 0x80;
        attach_reply[13..21].copy_from_slice(&self.root_handle);
        let n = self.mux.seal(lane, 105, tag, [0u8; 8], 0, &[], &attach_reply, &mut buf)?;
        write_lane_frame(conn, lane, &buf[..n])?;

        let (lane, n) = read_lane_frame(conn, &mut buf, msize)?
            .ok_or(SessionError::Protocol("missing sealed Tcompound"))?;
        let (tag, compound) = {
            let frame = self.mux.open(lane, &mut buf[..n])?;
            if frame.header.typ == 107 {
                return Err(SessionError::Protocol("client refused the clone"));
            }
            if frame.header.typ != 130 {
                return Err(SessionError::Protocol("expected Tcompound"));
            }
            if !ct_eq(&frame.header.fid_handle, &self.root_handle) {
                return Err(SessionError::Protocol("compound root handle mismatch"));
            }
            (frame.header.tag, parse_clone_compound(frame.body)?)
        };

        let nonce = random_16()?;
        let sid = self.vfs.open_clone(self.uid, &self.uname, self.peer, now_unix, nonce);
        let ack = self
            .vfs
            .write_ctl(sid, &compound.ctl)
            .map_err(|_| SessionError::Protocol("bad clone ctl"))?;
        if ack.len() > compound.read_count {
            return Err(SessionError::Protocol("clone read buffer too small"));
        }
        let cpu_session_id = u32::try_from(sid).map_err(|_| SessionError::SessionId)?;
        let session = self.vfs.session(sid).ok_or(SessionError::SessionId)?;
        let term_msize = session.msize;
        let cmd = session.cmd.clone();
        let dir = session.dir.clone();
        let term_cap_nonce = session.term_cap_nonce;
        let epoch = self.epoch;

        let next_handle_id = cpu_session_id.checked_add(1).ok_or(SessionError::SessionId)?;
        let write_count_u32 = u32::try_from(compound.write_count)
            .map_err(|_| SessionError::Protocol("write count overflow"))?;
        let ack_len_u32 =
            u32::try_from(ack.len()).map_err(|_| SessionError::Protocol("ack too large"))?;
        let mut reply = Vec::with_capacity(2 + 24 + 18 + 5 + 5 + ack.len());
        reply.extend_from_slice(&4u16.to_le_bytes());
        reply.push(111);
        reply.extend_from_slice(&1u16.to_le_bytes());
        reply.extend_from_slice(&qid_bytes(0x1000_0000 | u64::from(cpu_session_id)));
        let mut clone_handle = [0u8; 8];
        clone_handle[0..4].copy_from_slice(&next_handle_id.to_le_bytes());
        clone_handle[4] = 1;
        clone_handle[5] = 1;
        clone_handle[6..8].copy_from_slice(&epoch.to_le_bytes());
        reply.extend_from_slice(&clone_handle);
        reply.push(113);
        reply.extend_from_slice(&qid_bytes(0x1000_0000 | u64::from(cpu_session_id)));
        reply.extend_from_slice(&term_msize.saturating_sub(28).to_le_bytes());
        reply.push(119);
        reply.extend_from_slice(&write_count_u32.to_le_bytes());
        reply.push(117);
        reply.extend_from_slice(&ack_len_u32.to_le_bytes());
        reply.extend_from_slice(ack.as_bytes());
        let n = self.mux.seal(lane, 131, tag, self.root_handle, 0, &[], &reply, &mut buf)?;
        write_lane_frame(conn, lane, &buf[..n])?;
        buf.fill(0);
        core::hint::black_box(&buf);

        if !admitted() {
            self.mux.zeroize_all();
            return Err(SessionError::Revoked);
        }
        let expected_term_cap = self.mux.cutover_reverse_term(
            &self.h0,
            &self.session_secret,
            cpu_session_id,
            epoch,
            &term_cap_nonce,
        )?;
        Ok(ReverseCutover {
            mux: self.mux,
            cap,
            expected_term_cap,
            cpu_session_id,
            server_epoch: epoch,
            term_msize,
            cmd,
            dir,
            uname: self.uname,
            term_cap_nonce,
        })
    }
}

fn parse_attach(body: &[u8]) -> Result<(u32, &str, &str), SessionError> {
    if body.len() < 12 {
        return Err(SessionError::Protocol("short Tattach"));
    }
    let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let mut pos = 8usize;
    let (uname, tail) = read_string(body, pos)?;
    pos += tail;
    let (aname, aname_tail) = read_string(body, pos)?;
    pos += aname_tail;
    if pos != body.len() {
        return Err(SessionError::Protocol("trailing Tattach bytes"));
    }
    Ok((fid, uname, aname))
}

fn read_string(body: &[u8], at: usize) -> Result<(&str, usize), SessionError> {
    let len_at = at.checked_add(2).ok_or(SessionError::Protocol("bad string"))?;
    if body.len() < len_at {
        return Err(SessionError::Protocol("short string"));
    }
    let len = u16::from_le_bytes([body[at], body[at + 1]]) as usize;
    let start = len_at;
    let end = start.checked_add(len).ok_or(SessionError::Protocol("bad string"))?;
    let text = body.get(start..end).ok_or(SessionError::Protocol("short string"))?;
    let text = core::str::from_utf8(text).map_err(|_| SessionError::Protocol("non-UTF8 string"))?;
    Ok((text, 2 + len))
}

struct CloneRequest {
    ctl: String,
    write_count: usize,
    read_count: usize,
}

fn parse_clone_compound(body: &[u8]) -> Result<CloneRequest, SessionError> {
    let mut pos = 0usize;
    let nops = take_u16(body, &mut pos)?;
    if nops != 4 {
        return Err(SessionError::Protocol("expected four compound ops"));
    }
    if take_u8(body, &mut pos)? != 110 {
        return Err(SessionError::Protocol("op[0] must be Twalk"));
    }
    let base = take_u32(body, &mut pos)?;
    let newfid = take_u32(body, &mut pos)?;
    if base != CPU_ROOT_FID || newfid != CLONE_WORK_FID {
        return Err(SessionError::Protocol("clone walk fids"));
    }
    let nwname = take_u16(body, &mut pos)?;
    if nwname != 1 {
        return Err(SessionError::Protocol("clone must walk one name"));
    }
    let (name, _) = read_string_at(body, pos)?;
    pos += 2 + name.len();
    if name != "clone" {
        return Err(SessionError::Protocol("clone name"));
    }
    if take_u8(body, &mut pos)? != 112 {
        return Err(SessionError::Protocol("op[1] must be Topen"));
    }
    if take_u32(body, &mut pos)? != FID_CURRENT {
        return Err(SessionError::Protocol("open fid"));
    }
    if take_u8(body, &mut pos)? & 3 != ORDWR {
        return Err(SessionError::Protocol("open mode"));
    }
    if take_u8(body, &mut pos)? != 118 {
        return Err(SessionError::Protocol("op[2] must be Twrite"));
    }
    if take_u32(body, &mut pos)? != FID_CURRENT {
        return Err(SessionError::Protocol("write fid"));
    }
    if take_u64(body, &mut pos)? != 0 {
        return Err(SessionError::Protocol("write offset"));
    }
    let write_count = take_u32(body, &mut pos)? as usize;
    let end = pos.checked_add(write_count).ok_or(SessionError::Protocol("write length"))?;
    let ctl = body.get(pos..end).ok_or(SessionError::Protocol("short ctl"))?;
    let ctl = core::str::from_utf8(ctl)
        .map_err(|_| SessionError::Protocol("non-UTF8 ctl"))?
        .trim()
        .to_string();
    pos = end;
    if take_u8(body, &mut pos)? != 116 {
        return Err(SessionError::Protocol("op[3] must be Tread"));
    }
    if take_u32(body, &mut pos)? != FID_CURRENT {
        return Err(SessionError::Protocol("read fid"));
    }
    if take_u64(body, &mut pos)? != 0 {
        return Err(SessionError::Protocol("read offset"));
    }
    let read_count = take_u32(body, &mut pos)? as usize;
    if pos != body.len() {
        return Err(SessionError::Protocol("trailing compound bytes"));
    }
    if !ctl.starts_with("reverse-aead") {
        return Err(SessionError::Protocol("expected reverse-aead ctl"));
    }
    Ok(CloneRequest { ctl, write_count, read_count })
}

fn read_string_at(body: &[u8], at: usize) -> Result<(&str, usize), SessionError> {
    read_string(body, at)
}

fn take_u8(body: &[u8], pos: &mut usize) -> Result<u8, SessionError> {
    let value = *body.get(*pos).ok_or(SessionError::Protocol("short compound"))?;
    *pos += 1;
    Ok(value)
}

fn take_u16(body: &[u8], pos: &mut usize) -> Result<u16, SessionError> {
    let end = pos.checked_add(2).ok_or(SessionError::Protocol("short compound"))?;
    let slice = body.get(*pos..end).ok_or(SessionError::Protocol("short compound"))?;
    *pos = end;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn take_u32(body: &[u8], pos: &mut usize) -> Result<u32, SessionError> {
    let end = pos.checked_add(4).ok_or(SessionError::Protocol("short compound"))?;
    let slice = body.get(*pos..end).ok_or(SessionError::Protocol("short compound"))?;
    *pos = end;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn take_u64(body: &[u8], pos: &mut usize) -> Result<u64, SessionError> {
    let end = pos.checked_add(8).ok_or(SessionError::Protocol("short compound"))?;
    let slice = body.get(*pos..end).ok_or(SessionError::Protocol("short compound"))?;
    *pos = end;
    let bytes: [u8; 8] = slice.try_into().map_err(|_| SessionError::Protocol("short compound"))?;
    Ok(u64::from_le_bytes(bytes))
}

fn qid_bytes(path: u64) -> [u8; 13] {
    let mut out = [0u8; 13];
    out[0] = 0x80;
    out[5..13].copy_from_slice(&path.to_le_bytes());
    out
}

fn random_16() -> Result<[u8; 16], SessionError> {
    let mut out = [0u8; 16];
    let mut file = File::open("/dev/random").map_err(|_| SessionError::Resource("/dev/random"))?;
    file.read_exact(&mut out).map_err(|_| SessionError::Resource("/dev/random"))?;
    Ok(out)
}

fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut acc = 0u8;
    for (a, b) in left.iter().zip(right) {
        acc |= a ^ b;
    }
    acc == 0
}
