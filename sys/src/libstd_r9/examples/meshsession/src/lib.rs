//! `meshsession` — r9's canonical mesh session for userspace services.
//!
//! * [`segmented`] is the canonical protected-profile transport: bounded
//!   Factotum segmented RPC, `r9mesh\0\0` raw framing, contiguous `u32
//!   total || message` auth-fid streams over 9P, and full verified client
//!   identity extraction from the canonical `ServerDone` grant/credential.
//! * [`MeshSession::sealed`] is the sealed byte stream over the conversation.
//! * [`crl`] is the live canonical domain CRL (`R9CRL\0\0\0`), full
//!   certificate-reference and named-UID revocation checks, and the one
//!   staleness rule.
//! * [`peers`] resolves a host to a certified node id.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{Read, Write};

use crypto::identity::{CertificateRef, Domain, Principal, Uid};
use ds::idset64::IdSet64;
use zeroize::Zeroizing;

pub mod crl;
pub mod factotum;
pub mod ninep;
pub mod peers;
pub mod raw;
pub mod sealed;
pub mod segmented;

pub use crl::LiveCrl;
pub use factotum::{FileRpc, RpcLine, line_rpc};
pub use ninep::AuthenticatedClientIdentity;
pub use sealed::{Guard, SealedReader, SealedStream, SealedWriter};

/// factotum's rpc file.
pub const FACTOTUM_RPC: &str = "/mnt/factotum/rpc";

/// Which end of the handshake this is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Client,
    Server,
}

/// The canonical authenticated identity of the peer.
#[derive(Clone)]
pub struct MeshIdentity {
    pub uname: String,
    pub domain: Domain,
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub uid: Option<Uid>,
    pub principal: Principal,
    pub effective: IdSet64,
    pub server_epoch: u16,
    pub cap_token: [u8; 32],
    pub peer_node_id: [u8; 16],
    pub cap: String,
    pub groups: String,
}

impl core::fmt::Debug for MeshIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MeshIdentity")
            .field("uname", &self.uname)
            .field("domain", &self.domain)
            .field("leaf", &self.leaf)
            .field("parent", &self.parent)
            .field("uid", &self.uid)
            .field("principal", &self.principal)
            .field("effective", &self.effective.iter().collect::<Vec<_>>())
            .field("server_epoch", &self.server_epoch)
            .field("cap_token", &"<redacted>")
            .field("peer_node_id", &self.peer_node_id)
            .finish()
    }
}

impl PartialEq for MeshIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.uname == other.uname
            && self.domain == other.domain
            && self.leaf == other.leaf
            && self.parent == other.parent
            && self.uid == other.uid
            && self.principal == other.principal
            && self.effective.len() == other.effective.len()
            && self.effective.iter().eq(other.effective.iter())
            && self.server_epoch == other.server_epoch
            && self.cap_token == other.cap_token
            && self.peer_node_id == other.peer_node_id
            && self.cap == other.cap
            && self.groups == other.groups
    }
}

impl Eq for MeshIdentity {}

impl MeshIdentity {
    pub(crate) fn from_authenticated(
        uname: String,
        id: &AuthenticatedClientIdentity,
    ) -> MeshIdentity {
        MeshIdentity {
            uname,
            domain: id.domain,
            leaf: CertificateRef {
                domain: id.domain,
                issuer_id: id.issuer_id,
                serial: id.serial,
            },
            parent: id.parent,
            uid: id.uid,
            principal: id.principal,
            effective: id.effective.clone(),
            server_epoch: id.server_epoch,
            cap_token: id.cap_token,
            peer_node_id: id.peer_node_id.0,
            cap: String::new(),
            groups: String::new(),
        }
    }
}

impl From<&AuthenticatedClientIdentity> for MeshIdentity {
    fn from(id: &AuthenticatedClientIdentity) -> Self {
        Self::from_authenticated(String::new(), id)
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
    pub fn new(
        role: Role,
        identity: MeshIdentity,
        msize: u32,
        h0: [u8; 32],
        secret: [u8; 32],
    ) -> Self {
        Self { role, identity, msize, h0, secret: Zeroizing::new(secret) }
    }

    /// The transcript hash both ends agree on.
    pub fn h0(&self) -> [u8; 32] {
        self.h0
    }

    /// Seal the rest of the conversation: `r` and `w` are its two ends
    /// (`try_clone`s of one stream).
    pub fn sealed<R: Read, W: Write>(self, r: R, w: W) -> SealedStream<R, W> {
        SealedStream::new(self.role, &self.secret, &self.h0, self.msize, r, w)
    }
}

/// The per-packet guard that closes a sealed stream once `crl` revokes `id`.
pub fn revocation_guard(crl: std::sync::Arc<LiveCrl>, id: &MeshIdentity) -> Guard {
    let id = id.clone();
    std::sync::Arc::new(move || crl.check(&id))
}

fn subset_missing(have: &IdSet64, required: &IdSet64) -> Vec<u64> {
    required.difference(have).iter().collect()
}

/// The caller's effective set must contain every required group.
pub fn require_groups(id: &MeshIdentity, required: &IdSet64) -> Result<(), String> {
    check_groups(&id.effective, required)
}

pub(crate) fn check_groups(have: &IdSet64, required: &IdSet64) -> Result<(), String> {
    let missing = subset_missing(have, required);
    if !missing.is_empty() {
        return Err(format!(
            "Eperm: caller lacks required groups {}",
            missing.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
        ));
    }
    Ok(())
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

#[cfg(test)]
mod crl_tests;
#[cfg(test)]
mod tests;
