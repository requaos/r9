//! Full verified client identity carried by a canonical Factotum `ServerDone`.
//!
//! The grant and credential are checked for exact agreement with each other
//! and with the authenticated Noise transcript secret. Policy, revocation and
//! service authorization remain separate decisions at the consumer.

#![forbid(unsafe_code)]

use crypto::identity::{
    CertificateRef, Domain, GROUP_LIMITS, IssuerId, KeyId, NodeId, ParsedCredential, Principal,
    Serial, Subject, Uid,
};
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use r9_identity_transport::{Body, Kind, server_done};

const GRANT_FLAGS_NODE: u8 = 1;
const GRANT_FLAGS_NODE_USER: u8 = 3;
const GROUPS_LABEL: &[u8] = b"r9 mesh groups\0";

/// The complete authenticated identity of a mesh client.
#[derive(Clone)]
pub struct AuthenticatedClientIdentity {
    pub cap_token: [u8; 32],
    pub domain: Domain,
    pub issuer_id: IssuerId,
    pub issuer_kid: KeyId,
    pub serial: Serial,
    pub leaf_serial: u64,
    pub uid: Option<Uid>,
    pub principal_uid: u64,
    pub node_id: NodeId,
    pub peer_node_id: NodeId,
    pub principal: Principal,
    pub parent: Option<CertificateRef>,
    pub delegated_parent_serial: u64,
    pub serving_domain: Domain,
    pub server_epoch: u16,
    pub effective: IdSet64,
    pub effective_frame: Vec<u8>,
    pub credential: Vec<u8>,
    pub cert_flags: u8,
}

impl core::fmt::Debug for AuthenticatedClientIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AuthenticatedClientIdentity")
            .field("domain", &self.domain)
            .field("issuer_id", &self.issuer_id)
            .field("serial", &self.serial)
            .field("uid", &self.uid)
            .field("node_id", &self.node_id)
            .field("principal", &self.principal)
            .field("serving_domain", &self.serving_domain)
            .field("server_epoch", &self.server_epoch)
            .field("groups", &self.effective.iter().collect::<Vec<_>>())
            .field("credential_len", &self.credential.len())
            .finish()
    }
}

impl PartialEq for AuthenticatedClientIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.cap_token == other.cap_token
            && self.domain == other.domain
            && self.issuer_id == other.issuer_id
            && self.issuer_kid == other.issuer_kid
            && self.serial == other.serial
            && self.leaf_serial == other.leaf_serial
            && self.uid == other.uid
            && self.principal_uid == other.principal_uid
            && self.node_id == other.node_id
            && self.peer_node_id == other.peer_node_id
            && self.principal == other.principal
            && self.parent == other.parent
            && self.delegated_parent_serial == other.delegated_parent_serial
            && self.serving_domain == other.serving_domain
            && self.server_epoch == other.server_epoch
            && self.effective_frame == other.effective_frame
            && self.credential == other.credential
            && self.cert_flags == other.cert_flags
    }
}

impl Eq for AuthenticatedClientIdentity {}

impl AuthenticatedClientIdentity {
    /// Parse and cross-check a complete canonical `ServerDone`.
    pub fn from_server_done(done: &Body) -> Result<Self, String> {
        parse_server_done(done).map(|(identity, _)| identity)
    }

    pub fn parsed_credential(&self) -> Result<ParsedCredential, String> {
        ParsedCredential::from_bytes(&self.credential)
            .map_err(|e| format!("invalid credential: {e:?}"))
    }

    pub fn contains_group(&self, gid: u64) -> bool {
        self.effective.contains(gid)
    }
}

/// Parse one canonical `ServerDone`; returns the full identity and its parsed
/// credential. Every grant field must equal the signed credential claims.
pub(crate) fn parse_server_done(
    done: &Body,
) -> Result<(AuthenticatedClientIdentity, ParsedCredential), String> {
    done.expect(Kind::ServerDone).map_err(str::to_string)?;
    let server = server_done(done).map_err(str::to_string)?;
    let credential = ParsedCredential::from_bytes(server.credential)
        .map_err(|e| format!("invalid credential: {e:?}"))?;
    let leaf = credential.leaf().fields;
    let leaf_ref = leaf.reference;
    let principal = match leaf.subject {
        Subject::Node => Principal::Node(leaf_ref.domain, leaf.node_id()),
        Subject::User(uid) => Principal::User(leaf_ref.domain, uid),
        Subject::Authority(_) => return Err("authority is not a client principal".into()),
    };
    let (flags, uid) = match principal {
        Principal::Node(..) => (GRANT_FLAGS_NODE, None),
        Principal::User(_, uid) => (GRANT_FLAGS_NODE_USER, Some(uid)),
        Principal::Anonymous => return Err("anonymous credential".into()),
    };
    let grant = server.grant;
    let serving_domain = Domain(grant[64..80].try_into().expect("16 bytes"));
    if grant[12] != flags
        || grant[16..32] != leaf_ref.domain.0
        || grant[32..48] != *leaf_ref.issuer_id.as_bytes()
        || grant[48..56] != leaf_ref.serial.get().to_le_bytes()
        || grant[56..64] != uid.map_or([0; 8], |u| u.get().to_le_bytes())
        || serving_domain.0 == [0; 16]
        || server.shared[64..80] != leaf.node_id().0
    {
        return Err("inconsistent responder identity".into());
    }
    let effective_frame = &grant[144..];
    let effective = IdSet64::decode_exact(effective_frame, GROUP_LIMITS)
        .map_err(|e| format!("invalid effective set: {e:?}"))?;
    let mut hash = Blake3::new();
    hash.update(GROUPS_LABEL);
    hash.update(&serving_domain.0);
    hash.update(effective_frame);
    if grant[80..112] != hash.finalize() {
        return Err("inconsistent responder group commitment".into());
    }
    let parent = credential.authority().map(|ca| ca.fields.reference);
    let identity = AuthenticatedClientIdentity {
        cap_token: server.shared[32..64].try_into().expect("32 bytes"),
        domain: leaf_ref.domain,
        issuer_id: leaf_ref.issuer_id,
        issuer_kid: leaf.issuer_kid,
        serial: leaf_ref.serial,
        leaf_serial: leaf_ref.serial.get(),
        uid,
        principal_uid: uid.map_or(0, Uid::get),
        node_id: leaf.node_id(),
        peer_node_id: NodeId(server.shared[64..80].try_into().expect("16 bytes")),
        principal,
        parent,
        delegated_parent_serial: parent.map_or(0, |p| p.serial.get()),
        serving_domain,
        server_epoch: u16::from_le_bytes([grant[14], grant[15]]),
        effective,
        effective_frame: effective_frame.to_vec(),
        credential: server.credential.to_vec(),
        cert_flags: flags,
    };
    Ok((identity, credential))
}
