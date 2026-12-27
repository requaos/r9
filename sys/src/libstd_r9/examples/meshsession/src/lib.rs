//! `meshsession` — r9's mesh session for userspace services: the domain's
//! `Noise_IKpsk2` handshake with the keys in factotum, the group gate, and
//! a sealed duplex byte stream.
//!
//! * [`handshake`] / [`handshake_with`] drive factotum's
//!   `start proto=noise_ik role=client|server dom=<dom>` over a stream,
//!   relaying Message 1 (296 bytes) and Message 2 (112 bytes).  No end sees
//!   a long-term private key; factotum checks the peer's MeshCert chain and
//!   the domain's revocation list and hands back the session secret and the
//!   grant (`factotum::SERVER_DONE_LEN`).  The result is a
//!   [`MeshSession`]: the [`MeshIdentity`] and the secret it seals with.
//! * Two framings: [`Framing::Raw`] for services that are not 9P
//!   ([`raw`]: hello, status, Message 2), and [`Framing::Ninep`], cpusrv's
//!   plain `9P2000.aead` `Tversion`/`Tauth`/`Twrite`/`Tread` ([`ninep`]).
//! * The caller's identity is factotum's: after `done` the server asks
//!   factotum's `authinfo` (the name — the signed user directory's, or the
//!   decimal uid — and the `#¤/caphash` capability) and `attr`
//!   (`peergroups`).  An interactive server starts `need=user`, so factotum
//!   itself refuses a node certificate and a user missing from the
//!   directory ([`derive_user`]).
//! * [`require_groups`]: the caller's grant must carry every bit of a mask
//!   (cpusrv's `cpu_access`).
//! * [`MeshSession::sealed`]: a [`SealedStream`] over the conversation,
//!   `Read` + `Write`, re-keyed per direction.
//! * [`crl`]: the domain CRL, live, and the one staleness rule.
//! * [`peers`]: the node id a host name stands for.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{Read, Write};

use r9term_proto::handshake::BootstrapSecrets;
use zeroize::Zeroizing;

pub mod crl;
pub mod factotum;
pub mod ninep;
pub mod peers;
pub mod raw;
pub mod sealed;
pub mod segmented;

pub use crl::LiveCrl;
pub use factotum::{ClientFactotum, FileRpc, InitiatorFactotum, RpcLine, ServerFactotum};
pub use sealed::{Guard, SealedDuplex, SealedReader, SealedStream, SealedWriter};

/// factotum's rpc file.
pub const FACTOTUM_RPC: &str = "/mnt/factotum/rpc";

/// Which end of the handshake this is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Client,
    Server,
}

/// How the handshake is framed on the stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    /// [`raw`]: no 9P.
    Raw,
    /// [`ninep`]: cpusrv's `9P2000.aead` bootstrap.
    Ninep,
}

/// One handshake's settings.
#[derive(Clone, Debug)]
pub struct Params<'a> {
    /// The auth domain.
    pub dom: &'a str,
    /// The service the client asks for (`/mnt/cpu`, `rexexec`).
    pub aname: &'a str,
    /// The client's claimed user name (the client sends it).
    pub uname: &'a str,
    /// More factotum attributes for the client's start (`node=<hex>`).
    pub keyspec: &'a str,
    pub framing: Framing,
    /// The largest frame either end will send.
    pub max_msize: u32,
    /// The groups a server requires of the caller (0: none).
    pub required_groups: u64,
    /// The server's epoch, announced in the 9P framing's `Rversion`.
    pub epoch: u16,
    /// An interactive session (cpu, rexexec): factotum's `need=user`, and
    /// the user must have a directory entry ([`derive_user`]).
    pub interactive: bool,
    /// The domain CRL a server admits new sessions by
    /// ([`LiveCrl::admit_new`]) and checks the caller's grant against; a
    /// client also refuses to dial while its local view is stale.
    pub crl: Option<&'a LiveCrl>,
    /// The peer's 16-byte node id both ends expect; the handshake is
    /// refused when the authenticated peer names another node.
    pub expected_peer_node: Option<[u8; 16]>,
}

impl<'a> Params<'a> {
    /// Raw framing, no group gate, 64 KiB frames.
    pub fn new(dom: &'a str, aname: &'a str) -> Self {
        Params {
            dom,
            aname,
            uname: "",
            keyspec: "",
            framing: Framing::Raw,
            max_msize: 65_536,
            required_groups: 0,
            epoch: 1,
            interactive: false,
            crl: None,
            expected_peer_node: None,
        }
    }
}

/// Parse a 32-hex-digit mesh node id.
pub fn parse_node_id_hex(text: &str) -> Result<[u8; 16], String> {
    let text = text.trim();
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("mesh node id must be 32 hex digits".into());
    }
    let mut out = [0u8; 16];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "mesh node id is not hex".to_string())?;
    }
    Ok(out)
}

/// Format a 16-byte mesh node id as 32 lowercase hex digits.
pub fn node_id_hex(node: &[u8; 16]) -> String {
    node.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Check an authenticated session's peer node id against an expectation.
pub fn check_expected_peer(peer: &[u8; 16], expected: Option<[u8; 16]>) -> Result<(), String> {
    if let Some(expected) = expected
        && *peer != expected
    {
        return Err(format!(
            "Eperm: authenticated peer node {} is not expected node {}",
            node_id_hex(peer),
            node_id_hex(&expected)
        ));
    }
    Ok(())
}

/// Who the other end proved to be.  On a server every field comes from
/// factotum: the grant it signed, `uname` and `cap` from its `authinfo`
/// ([`derive_user`]) and `groups` from its `attr`; on a client the principal
/// fields are zero and `peer_node_id` is the server's node.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MeshIdentity {
    pub uname: String,
    pub principal_uid: u32,
    pub leaf_serial: u32,
    pub delegated_parent_serial: u32,
    pub delegated_parent_uid: u32,
    pub groups_mask: u64,
    pub cert_flags: u8,
    pub server_epoch: u16,
    pub cap_token: [u8; 32],
    pub peer_node_id: [u8; 16],
    /// factotum's `#¤/capuse` capability to become `uname` (empty when this
    /// process may not mint one).
    pub cap: String,
    /// The directory's names for the caller's groups (`peergroups`).
    pub groups: String,
}

impl MeshIdentity {
    pub(crate) fn from_grant(uname: String, g: &ninep::AuthenticatedClientIdentity) -> Self {
        MeshIdentity {
            cap: String::new(),
            groups: String::new(),
            uname,
            principal_uid: g.principal_uid,
            leaf_serial: g.leaf_serial,
            delegated_parent_serial: g.delegated_parent_serial,
            delegated_parent_uid: g.delegated_parent_uid,
            groups_mask: g.groups_mask,
            cert_flags: g.cert_flags,
            server_epoch: g.server_epoch,
            cap_token: g.cap_token,
            peer_node_id: g.peer_node_id,
        }
    }
}

/// An authenticated conversation's state: the identity and the secret.
pub struct MeshSession {
    pub role: Role,
    pub identity: MeshIdentity,
    pub msize: u32,
    h0: [u8; 32],
    secret: Zeroizing<[u8; 32]>,
}

impl MeshSession {
    /// The transcript hash both ends agree on.
    pub fn h0(&self) -> [u8; 32] {
        self.h0
    }

    /// Seal the rest of the conversation: `r` and `w` are its two ends
    /// (`try_clone`s of one stream).
    pub fn sealed<R: Read, W: Write>(self, r: R, w: W) -> SealedStream<R, W> {
        SealedStream::new(self.role, &self.secret, &self.h0, self.msize, r, w)
    }

    /// Seal the rest of the conversation as one synchronous duplex.
    pub fn sealed_duplex<R: Read, W: Write>(self, r: R, w: W) -> SealedDuplex<R, W> {
        self.sealed(r, w).into_duplex()
    }

    /// The secrets cpusrv's sealed `/mnt/cpu` clone starts from (a client's).
    pub fn into_bootstrap(self) -> BootstrapSecrets {
        BootstrapSecrets {
            session_secret: Zeroizing::new(*self.secret),
            h0: self.h0,
            cap_grant: crypto::noise_ik::CapGrant {
                cap_token: self.identity.cap_token,
                principal_uid_le: self.identity.principal_uid.to_le_bytes(),
                cert_serial_le: self.identity.leaf_serial.to_le_bytes(),
                groups_mask_le: self.identity.groups_mask.to_le_bytes(),
            },
            peer_node_id: self.identity.peer_node_id,
            negotiated_msize: self.msize,
        }
    }
}

/// The session user: the name factotum's `authinfo` gave the caller.
///
/// factotum names a user certificate's principal (`CertFlags::USER`, uid
/// neither 0 nor the anonymous one) by its row in the domain's signed user
/// directory, or its decimal uid; a node certificate gets no authinfo
/// (`name` is `None`) and opens no user session.  An interactive session
/// (owner decision Q1: cpu, rexexec, console) needs a directory entry, as
/// `crypto::userdir::interactive_name` has it: factotum's `need=user`
/// refuses the rest, and a bare decimal uid is refused here as well.  A name
/// the client sent is accepted only when it is that name; it never
/// replaces it.
pub fn derive_user(
    principal_uid: u32,
    cert_flags: u8,
    name: Option<&str>,
    claimed: &str,
    interactive: bool,
) -> Result<String, String> {
    let Some(name) = name.filter(|_| cert_flags & crypto::cert::CertFlags::USER != 0) else {
        return Err("Eperm: a node certificate cannot open a user session".into());
    };
    if interactive && name == principal_uid.to_string() {
        return Err(format!(
            "Eperm: uid {principal_uid} has no directory entry; an interactive session needs one"
        ));
    }
    if !claimed.is_empty() && claimed != name {
        return Err(format!("Eperm: uname {claimed} is not the certificate's user {name}"));
    }
    Ok(name.to_string())
}

/// The per-packet guard that closes a sealed stream once `crl` revokes `id`.
pub fn revocation_guard(crl: std::sync::Arc<LiveCrl>, id: &MeshIdentity) -> Guard {
    let id = id.clone();
    std::sync::Arc::new(move || crl.check(&id))
}

/// A grant the live CRL revokes is refused (factotum checked its own copy).
pub(crate) fn check_grant(
    crl: Option<&LiveCrl>,
    g: &ninep::AuthenticatedClientIdentity,
) -> Result<(), String> {
    match crl {
        Some(c) => c.check(&MeshIdentity::from_grant(String::new(), g)),
        None => Ok(()),
    }
}

/// `mask & !have`, as words.
pub(crate) fn check_groups(have: u64, mask: u64) -> Result<(), String> {
    if have & mask != mask {
        return Err(format!("Eperm: caller lacks required groups 0x{:x}", mask & !have));
    }
    Ok(())
}

/// The caller's grant must carry every group in `mask`.
pub fn require_groups(id: &MeshIdentity, mask: u64) -> Result<(), String> {
    check_groups(id.groups_mask, mask)
}

/// The handshake with `rpc` as factotum.
pub fn handshake_with<S: Read + Write, R: RpcLine>(
    stream: &mut S,
    rpc: R,
    role: Role,
    p: &Params<'_>,
) -> Result<MeshSession, String> {
    match (role, p.framing) {
        (Role::Client, framing) => {
            if let Some(crl) = p.crl {
                crl.admit_new()?;
            }
            let mut f = ClientFactotum::new(rpc);
            let params = format!("dom={} {}", p.dom, p.keyspec);
            let (done, h0, msize) = match framing {
                Framing::Raw => {
                    let (done, h0) =
                        raw::client(stream, &mut f, params.trim_end(), p.aname, p.uname)?;
                    (done, h0, p.max_msize)
                }
                Framing::Ninep => {
                    let b = ninep::run_initiator_phase1(
                        stream,
                        &mut f,
                        params.trim_end(),
                        p.uname,
                        p.aname,
                        p.max_msize,
                    )?;
                    check_expected_peer(&b.peer_node_id, p.expected_peer_node)?;
                    return Ok(MeshSession {
                        role,
                        identity: MeshIdentity {
                            uname: p.uname.to_string(),
                            cap_token: b.cap_grant.cap_token,
                            peer_node_id: b.peer_node_id,
                            ..MeshIdentity::default()
                        },
                        msize: b.negotiated_msize,
                        h0: b.h0,
                        secret: Zeroizing::new(*b.session_secret),
                    });
                }
            };
            check_expected_peer(&done.peer_node_id, p.expected_peer_node)?;
            Ok(MeshSession {
                role,
                identity: MeshIdentity {
                    uname: p.uname.to_string(),
                    cap_token: done.cap_token,
                    peer_node_id: done.peer_node_id,
                    ..MeshIdentity::default()
                },
                msize,
                h0,
                secret: Zeroizing::new(done.session_secret),
            })
        }
        (Role::Server, Framing::Raw) => {
            let mut f = ServerFactotum::new(rpc);
            let out = raw::server(
                stream,
                &mut f,
                p.dom,
                p.aname,
                p.required_groups,
                p.interactive,
                p.crl,
            )?;
            check_expected_peer(&out.identity.peer_node_id, p.expected_peer_node)?;
            Ok(MeshSession {
                role,
                identity: out.mesh_identity(),
                msize: p.max_msize,
                h0: out.h0,
                secret: Zeroizing::new(out.session_secret),
            })
        }
        (Role::Server, Framing::Ninep) => {
            let mut f = ServerFactotum::new(rpc);
            let out = ninep::run_responder(
                stream,
                &mut f,
                p.dom,
                &[p.aname],
                p.max_msize,
                p.required_groups,
                p.epoch,
                p.interactive,
                p.crl,
            )?;
            check_expected_peer(&out.identity.peer_node_id, p.expected_peer_node)?;
            Ok(MeshSession {
                role,
                identity: out.mesh_identity(),
                msize: out.negotiated_msize,
                h0: out.h0,
                secret: Zeroizing::new(out.session_secret),
            })
        }
    }
}

/// The calling process's user, as the kernel names it.
pub fn local_user() -> String {
    let path = if cfg!(target_os = "r9") { "#c/user" } else { "/dev/user" };
    std::fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("user").ok())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "none".to_string())
}

/// The raw handshake through this process's factotum, the client claiming
/// the local user.
pub fn handshake<S: Read + Write>(
    stream: &mut S,
    role: Role,
    dom: &str,
    aname: &str,
) -> Result<MeshSession, String> {
    let user = local_user();
    let mut p = Params::new(dom, aname);
    p.uname = &user;
    handshake_with(stream, FileRpc::open(FACTOTUM_RPC)?, role, &p)
}

#[cfg(test)]
mod crl_tests;
#[cfg(test)]
mod tests;
