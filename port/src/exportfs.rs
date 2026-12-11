//! exportfs — the real `9P2000.aead` responder (DIST-15 Part A,
//! `docs/factotum-mesh-bringup.md` §§10–11).
//!
//! [`ServerBootstrapDriver`] runs the cleartext half: a `Tversion` offer of
//! `"9P2000.aead"` is answered with `msize[4] version[] epoch[2]` (D-05),
//! every plain frame whole is absorbed into the bootstrap transcript, and the
//! afid exchange's final `Tread` finishes the `Noise_IKpsk2` exchange through
//! a [`FactotumRpcChan`] and produces an [`ExportSession`].  A plain
//! `"9P2000"` offer is delegated to the legacy gateway (`06-07`).
//!
//! [`ExportSession`] opens sealed packets, dispatches the base 9P operations
//! to an [`ExportVfs`], and seals the replies.  [`verify_active_cap_entry`]
//! is the O(1) mid-session revocation check against a Roaring CRL.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crypto::cert::{CertError, CrlChecker, MeshCert, RoaringCrl};
use crypto::key::Key;

use crate::chan::msg::{self, Msg};
use crate::chan::tlv::Exts;
use crate::chan::transport::{
    Handshake, RekeyIncoming, Role, Session, TransportConfig, is_rekey_traffic,
};
use crate::devmnt::{FactotumExchange, FactotumRpcChan, MntAuthError};
use crate::chan::wire::{self, Unverified};
use crate::dat::Qid;

/// A non-console boot-stage marker (plan 06-08's live Twrite hunt): the
/// live kernel cannot print once the console path is suspect, so each
/// bootstrap step publishes a number that `#m/status` serves.
pub(crate) static BOOT_STAGE: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(0);

/// The current boot stage.
pub fn boot_stage() -> u8 {
    BOOT_STAGE.load(core::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn stage(n: u8) {
    BOOT_STAGE.store(n, core::sync::atomic::Ordering::Relaxed);
}

/// The responder's dialect decision after `Tversion` (D-08).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialectDecision {
    /// The peer speaks `9P2000.aead`; the reply carries this msize.
    NativeAead { negotiated_msize: u32 },
    /// A plain `9P2000` peer: hand it to the legacy gateway (plan 06-07).
    DelegateLegacyGateway,
}

/// The file operations an export session serves.
pub trait ExportVfs {
    /// The tree's root qid.
    fn root_qid(&self) -> Qid;
    /// Walk one component from `from` (the fid's current qid).
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str>;
    /// Read `count` bytes at `offset`.
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str>;
    /// Write `data` at `offset`, returning the byte count.
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str>;
    /// Release a fid's server state.
    fn clunk(&mut self, _qid: &Qid) {}
}

/// A tiny in-memory tree used by the host pins.
pub struct SimpleVfs {
    root: Qid,
    entries: BTreeMap<Vec<u8>, (Qid, Vec<u8>)>,
    next_path: u64,
}

impl SimpleVfs {
    /// An empty root.
    pub fn new() -> SimpleVfs {
        SimpleVfs { root: Qid { path: 1, vers: 0, typ: 0x80 }, entries: BTreeMap::new(), next_path: 2 }
    }

    /// Add a file.
    pub fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        let qid = Qid { path: self.next_path, vers: 0, typ: 0 };
        self.next_path += 1;
        self.entries.insert(name.to_vec(), (qid, bytes.to_vec()));
        qid
    }

    fn by_id(&self, id: u64) -> Option<&(Qid, Vec<u8>)> {
        self.entries.values().find(|(qid, _)| qid.path == id)
    }
}

impl ExportVfs for SimpleVfs {
    fn root_qid(&self) -> Qid {
        self.root
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("exportfs: no such file");
        }
        self.entries.get(name).map(|(qid, _)| *qid).ok_or("exportfs: no such file")
    }
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
        let (_, bytes) = self.by_id(qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = (start + count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
        let (_, bytes) = self.entries.values_mut().find(|(q, _)| q.path == qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        if start + data.len() > bytes.len() {
            bytes.resize(start + data.len(), 0);
        }
        bytes[start..start + data.len()].copy_from_slice(data);
        Ok(data.len() as u32)
    }
    fn clunk(&mut self, _qid: &Qid) {}
}

/// The cleartext bootstrap for one server connection.
pub struct ServerBootstrapDriver {
    handshake: Handshake,
    epoch: u16,
    msize: u32,
    session: Option<Session>,
    server_exchange: Vec<u8>,
}

impl ServerBootstrapDriver {
    /// A fresh server driver whose `Rversion` names `epoch`.
    pub fn new(epoch: u16, config: TransportConfig) -> ServerBootstrapDriver {
        ServerBootstrapDriver {
            handshake: Handshake::new(Role::Server, config),
            epoch,
            msize: config.msize,
            session: None,
            server_exchange: Vec::new(),
        }
    }

    /// The epoch this driver answers with.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// Handle one cleartext frame, returning the reply and (on the final
    /// `Tread`) the sealed session.
    pub fn on_plain_frame(
        &mut self,
        frame: &[u8],
        factotum: &mut dyn crate::devmnt::FactotumRpcChan,
    ) -> core::result::Result<(Vec<u8>, Option<ExportSession>, Option<DialectDecision>), MntAuthError>
    {
        if frame.len() < 7 {
            return Err(MntAuthError::Protocol);
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        stage(1);
        match typ {
            wire::TVERSION => {
                let Msg::Tversion { msize, version } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                if version != crate::chan::VERSION_AEAD {
                    let reply = plain_frame(
                        wire::RVERSION,
                        tag,
                        &msg_body(&Msg::Rversion { msize: self.msize, version: b"9P2000".to_vec() })?,
                    );
                    self.handshake.absorb_plain(frame);
                    self.handshake.absorb_plain(&reply);
                    return Ok((reply, None, Some(DialectDecision::DelegateLegacyGateway)));
                }
                let answer = msize.min(self.msize);
                self.msize = answer;
                let reply = plain_aead_rversion(tag, answer, self.epoch)?;
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, Some(DialectDecision::NativeAead { negotiated_msize: answer })))
            }
            wire::TAUTH => {
                let reply = plain_frame(
                    wire::RAUTH,
                    tag,
                    &msg_body(&Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } })?,
                );
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, None))
            }
            wire::TWRITE => {
                stage(2);
                let Msg::Twrite { data, .. } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                stage(3);
                let reply = plain_frame(
                    wire::RWRITE,
                    tag,
                    &msg_body(&Msg::Rwrite { count: data.len() as u32 })?,
                );
                stage(4);
                self.server_exchange = factotum.exchange(&data)?;
                self.handshake.absorb_plain(frame);
                stage(5);
                self.handshake.absorb_plain(&reply);
                stage(6);
                Ok((reply, None, None))
            }
            wire::TREAD => {
                stage(7);
                let exchange = core::mem::take(&mut self.server_exchange);
                stage(8);
                let reply = plain_frame(wire::RREAD, tag, &msg_body(&Msg::Rread { data: exchange })?);
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                let secret = factotum.session_secret()?;
                stage(9);
                self.session = Some(self.handshake.finish(secret));
                let session = self.session.take().map(|session| ExportSession {
                    session,
                    msize: self.msize,
                    fids: BTreeMap::new(),
                    generation: 0,
                });
                Ok((reply, session, None))
            }
            _ => Err(MntAuthError::Protocol),
        }
    }
}

/// One sealed server session.
pub struct ExportSession {
    session: Session,
    msize: u32,
    fids: BTreeMap<u32, Qid>,
    generation: u32,
}

impl ExportSession {
    /// The negotiated msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Open one sealed request, dispatch it to `vfs`, and seal the reply.
    /// In-band re-key traffic goes to the session's exchange instead; it can
    /// produce several sealed packets, so the return is a list.
    pub fn handle_packet(
        &mut self,
        packet: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let verified = {
            let unverified = Unverified::new(packet, self.msize).map_err(|_| MntAuthError::Protocol)?;
            self.session.open(unverified, now).map_err(|_| MntAuthError::Protocol)?
        };
        let typ = verified.header().typ;
        let tag = verified.header().tag;
        let handle = verified.header().fid_handle;
        let message = match msg::decode_body(typ, verified.body()) {
            Ok(message) => message,
            Err(_) => return Err(MntAuthError::Protocol),
        };
        if is_rekey_traffic(tag, &message) {
            let mut exchange = FactotumExchange::new(factotum, Role::Server);
            let mut replies = self
                .session
                .rekey_step(
                    &mut exchange,
                    Some(RekeyIncoming { tag, message: &message }),
                    now,
                )
                .map_err(|_| MntAuthError::Protocol)?;
            let mut extra = self
                .session
                .rekey_step(&mut exchange, None, now)
                .map_err(|_| MntAuthError::Protocol)?;
            replies.append(&mut extra);
            if self.session.generation() > self.generation {
                self.generation = self.session.generation();
                crate::println!("mesh: rekey server generation={}", self.generation);
            }
            return Ok(replies);
        }
        let (reply_type, reply) = match dispatch_base(message, &mut self.fids, vfs, self.msize) {
            Ok(pair) => pair,
            Err(ename) => return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]),
        };
        let body = msg_body(&reply)?;
        let frame = self
            .session
            .seal(reply_type, tag, handle, &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    fn seal_error(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        self.session
            .seal(wire::RERROR, tag, handle, &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)
    }
}

/// The base 9P operation set, shared by the sealed [`ExportSession`] and the
/// cleartext legacy gateway.  `Err` names the `Rerror` text.
pub(crate) fn dispatch_base(
    message: Msg,
    fids: &mut BTreeMap<u32, Qid>,
    vfs: &mut dyn ExportVfs,
    msize: u32,
) -> core::result::Result<(u8, Msg), &'static str> {
    let pair = match message {
            Msg::Tattach { fid, .. } => {
                let qid = vfs.root_qid();
                fids.insert(fid, qid);
                (wire::RATTACH, Msg::Rattach { qid })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let mut qids = Vec::new();
                let mut from = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                for name in &wname {
                    match vfs.walk(&from, name) {
                        Ok(qid) => {
                            qids.push(qid);
                            from = qid;
                        }
                        Err(_) => return Err("no such file"),
                    }
                }
                fids.insert(newfid, from);
                (wire::RWALK, Msg::Rwalk { wqid: qids })
            }
            Msg::Topen { fid, .. } => {
                let qid = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                (wire::ROPEN, Msg::Ropen { qid, iounit: msize })
            }
            Msg::Tread { fid, offset, count } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let data = vfs.read(&qid, offset, count)?;
                (wire::RREAD, Msg::Rread { data })
            }
            Msg::Twrite { fid, offset, data } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let count = vfs.write(&qid, offset, &data)?;
                (wire::RWRITE, Msg::Rwrite { count })
            }
            Msg::Tclunk { fid } => {
                if let Some(qid) = fids.remove(&fid) {
                    vfs.clunk(&qid);
                }
                (wire::RCLUNK, Msg::Rclunk)
            }
            _ => return Err("unsupported"),
        };
        Ok(pair)
    }

/// The O(1) mid-session capability revocation check (`verify_active_cap_entry`).
pub fn verify_active_cap_entry(crl: &RoaringCrl, cert: &MeshCert) -> core::result::Result<(), CertError> {
    let serial = cert.serial_id();
    if crl.is_serial_revoked(serial) {
        return Err(CertError::RevokedSerial(serial));
    }
    let uid = cert.principal_uid();
    if uid != 0 && crl.is_principal_revoked(uid) {
        return Err(CertError::RevokedPrincipal(uid));
    }
    Ok(())
}

/// Encode one message body.
fn msg_body(message: &Msg) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).map_err(|_| MntAuthError::Protocol)?;
    Ok(out)
}

/// Frame one cleartext message.
fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// The `Rversion` with the D-05 `epoch[2]` tail.
fn plain_aead_rversion(tag: u16, msize: u32, epoch: u16) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut body = Vec::new();
    body.extend_from_slice(&msize.to_le_bytes());
    body.extend_from_slice(&(crate::chan::VERSION_AEAD.len() as u16).to_le_bytes());
    body.extend_from_slice(crate::chan::VERSION_AEAD);
    body.extend_from_slice(&epoch.to_le_bytes());
    Ok(plain_frame(wire::RVERSION, tag, &body))
}

/// The `Key` type is named in the trait re-export for callers.
pub type SessionSecret = Key;

/// An inbound connection source: the kernel listener's accepted TCP pairs,
/// or an in-memory test queue.  The TCP adapter (`#M` ctl `listen`) is wired
/// by the two-VM harness in 06-08; this trait is the seam it fills.
pub trait ConnectionListener {
    /// Accept one connection: the read and write halves of its byte stream.
    fn accept(&mut self) -> Option<(alloc::boxed::Box<dyn crate::devmnt::MntIo>, alloc::boxed::Box<dyn crate::devmnt::MntIo>)>;
}

/// Serve one accepted connection: the plain bootstrap, then sealed requests
/// until the peer closes.
pub fn serve_connection(
    listener: &mut dyn ConnectionListener,
    factotum: &mut dyn FactotumRpcChan,
    vfs: &mut dyn ExportVfs,
    epoch: u16,
    now: u64,
) -> core::result::Result<(), MntAuthError> {
    let (mut io_r, mut io_w) = listener.accept().ok_or(MntAuthError::Protocol)?;
    let config = TransportConfig::default();
    let mut driver = ServerBootstrapDriver::new(epoch, config);
    let msize = config.msize;
    loop {
        let frame = read_frame(&mut *io_r, msize)?;
        let (reply, session, _) = driver.on_plain_frame(&frame, factotum)?;
        write_frame(&mut *io_w, &reply)?;
        if let Some(mut session) = session {
            loop {
                let mut packet = match read_frame(&mut *io_r, msize) {
                    Ok(packet) => packet,
                    Err(_) => return Ok(()),
                };
                let replies = session.handle_packet(&mut packet, vfs, now, factotum)?;
                for reply in &replies {
                    write_frame(&mut *io_w, reply)?;
                }
            }
        }
    }
}

fn read_frame(io: &mut dyn crate::devmnt::MntIo, msize: u32) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut prefix = [0u8; 4];
    read_exact(io, &mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err(MntAuthError::Protocol);
    }
    let mut frame = alloc::vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact(io, &mut frame[4..])?;
    Ok(frame)
}

fn read_exact(io: &mut dyn crate::devmnt::MntIo, buf: &mut [u8]) -> core::result::Result<(), MntAuthError> {
    let mut got = 0;
    while got < buf.len() {
        let n = io.read_some(&mut buf[got..]).map_err(|_| MntAuthError::Protocol)? as usize;
        if n == 0 {
            return Err(MntAuthError::Protocol);
        }
        got += n;
    }
    Ok(())
}

fn write_frame(io: &mut dyn crate::devmnt::MntIo, frame: &[u8]) -> core::result::Result<(), MntAuthError> {
    let n = io.write_msg(frame).map_err(|_| MntAuthError::Protocol)? as usize;
    if n != frame.len() {
        return Err(MntAuthError::Protocol);
    }
    Ok(())
}
