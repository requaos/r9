//! Where factotum seals an enrolled mesh identity (login step 6).
//!
//! factotum is the only process that ever holds a `mesh_id` `!priv`, so the
//! vault write happens here, behind ctl `seal`, never in the tool that asked
//! for it.  [`VaultSink`] is the seam the passphrase vault (login step 4,
//! `LOGIN-MESH-DESIGN.md` §5a) plugs into: [`MemVault`] is the host tests'
//! sink, and an [`crate::env::Env`] without one refuses `seal`.

use crypto::cert::{CertFlags, MESH_CERT_LEN, MeshCert};

use crate::keyring::zeroize_bytes;

/// What an enrolled certificate makes its holder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VaultKind {
    /// A machine: `NODE` only, unlocked unattended at boot.
    Node,
    /// A person: `USER`, unlocked by their passphrase at login.
    User,
}

impl VaultKind {
    /// The kind a certificate's flags name.
    pub fn of(cert: &MeshCert) -> VaultKind {
        if cert.cert_flags & CertFlags::USER != 0 { VaultKind::User } else { VaultKind::Node }
    }
}

/// One identity to seal: the key, its certificate and the trust anchor that
/// verified it.
#[derive(Clone)]
pub struct VaultRecord {
    /// The vault file the caller named.
    pub path: String,
    /// The auth domain.
    pub dom: String,
    /// The `role=` the key carries, `None` for both.
    pub role: Option<String>,
    /// The X25519 secret.  Only a sink sees it.
    pub private: [u8; 32],
    /// The 152-byte certificate binding its public half.
    pub cert: [u8; MESH_CERT_LEN],
    /// The domain authority's key id, when the `mesh_ca` key names one.
    pub ca_kid: Option<u16>,
    /// The domain authority's Ed25519 key.
    pub ca_pub: [u8; 32],
    /// The `mesh_ca` epoch at sealing.
    pub epoch: u16,
    /// Node or user.
    pub kind: VaultKind,
}

impl Drop for VaultRecord {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.private);
    }
}

impl core::fmt::Debug for VaultRecord {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VaultRecord")
            .field("path", &self.path)
            .field("dom", &self.dom)
            .field("role", &self.role)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// A vault backend.
pub trait VaultSink {
    /// Seal `record` at `record.path`, replacing what was there for its domain.
    fn store(&mut self, record: &VaultRecord) -> Result<(), String>;
}

/// The host tests' sink: records kept in memory.
#[derive(Default)]
pub struct MemVault {
    pub records: Vec<VaultRecord>,
}

impl VaultSink for MemVault {
    fn store(&mut self, record: &VaultRecord) -> Result<(), String> {
        self.records.retain(|r| !(r.path == record.path && r.dom == record.dom));
        self.records.push(record.clone());
        Ok(())
    }
}
