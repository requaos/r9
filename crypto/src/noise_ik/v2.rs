//! Certified IK. All state is per attempt; transport framing lives outside Noise.

use super::{
    AUTH_FLAG_HAS_CERT, AUTH_FLAG_HAS_CHAIN, Blake3, Dh25519, NoiseError, SymmetricState, X25519,
    ct_eq, keyed_tag, node_id_from_pubkey,
};
use crate::identity::{
    CertificateRef, CredentialError, CrlError, CrlState, Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN,
    ParsedCredential, Principal, RootPin, VerifiedCredential,
};
use crate::mac::blake3_hash;
use alloc::vec::Vec;
use ds::idset64::{self, IdSet64};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;

const PROLOGUE: &[u8] = b"9P2000.aead/factotum";
const PREFIX: usize = 144;
pub const MAX_GRANT: usize = PREFIX + GROUP_LIMITS.bytes;
pub const MAX_MSG1: usize = 144 + MAX_CREDENTIAL_LEN;
pub const MAX_MSG2: usize = 64 + MAX_GRANT;
pub type Secret = Zeroizing<[u8; 32]>;
pub type Salt = Zeroizing<[u8; 8]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Length,
    Allocation,
    Noise(NoiseError),
    Credential(CredentialError),
    Crl(CrlError),
    Set(idset64::Error),
    Metadata,
    Grant,
    Denied,
}

impl From<NoiseError> for Error {
    fn from(e: NoiseError) -> Self {
        Self::Noise(e)
    }
}

impl From<CredentialError> for Error {
    fn from(e: CredentialError) -> Self {
        Self::Credential(e)
    }
}

impl From<idset64::Error> for Error {
    fn from(e: idset64::Error) -> Self {
        Self::Set(e)
    }
}

fn buffer(len: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

struct Plain(Vec<u8>);

impl Drop for Plain {
    fn drop(&mut self) {
        self.0.as_mut_slice().zeroize();
    }
}

/// One trusted publication point, maintained under this pin (including trusted rotations).
#[derive(Clone, Copy)]
pub struct Trust<'a> {
    pub pin: &'a RootPin,
    pub crl: &'a CrlState,
    pub epoch_floor: u16,
}

impl Trust<'_> {
    fn verify<'a>(
        self,
        credential: &'a ParsedCredential,
        public: &[u8; 32],
        now: u64,
    ) -> Result<(VerifiedCredential<'a>, u16), Error> {
        let fresh = self.crl.fresh(now).map_err(Error::Crl)?;
        let epoch = crate::crl::current_epoch(fresh.fields().current_epoch, self.epoch_floor);
        Ok((credential.verify(self.pin, public, epoch, &fresh)?, epoch))
    }
}

/// Borrow protected material only while processing a complete message.
pub struct Local<'a> {
    pub secret: &'a [u8; 32],
    pub psk: &'a [u8; 32],
    pub credential: &'a [u8],
    pub trust: Trust<'a>,
}

pub struct Client<'a> {
    pub local: Local<'a>,
    pub server_pin: [u8; 32],
    pub policy_domain: Domain,
}

pub struct Pending {
    sym: SymmetricState,
    ephemeral: Secret,
    server_pin: [u8; 32],
    policy_domain: Domain,
    credential_hash: [u8; 32],
}

pub struct Outcome {
    pub session_secret: Secret,
    pub peer_static_pub: [u8; 32],
    grant: Plain,
}

impl Outcome {
    pub fn peer_node_id(&self) -> [u8; 16] {
        node_id_from_pubkey(&self.peer_static_pub)
    }
    pub fn token(&self) -> &[u8; 32] {
        self.grant.0[112..144].try_into().unwrap()
    }
    pub fn grant(&self) -> &[u8] {
        &self.grant.0
    }
}

pub struct ServerOutcome {
    pub outcome: Outcome,
    auth: Plain,
}

impl ServerOutcome {
    pub fn peer_credential(&self) -> &[u8] {
        &self.auth.0[16..]
    }
}

fn flags(credential: &ParsedCredential) -> u8 {
    AUTH_FLAG_HAS_CERT | if credential.authority().is_some() { AUTH_FLAG_HAS_CHAIN } else { 0 }
}

fn covers(peer: &VerifiedCredential<'_>, epoch: u16) -> bool {
    core::iter::once(peer.leaf())
        .chain(peer.authority())
        .all(|c| (c.fields.valid_from..=c.fields.expires).contains(&epoch))
}

impl Client<'_> {
    /// Supply a new ephemeral secret and salt for every attempt. No mount flags are defined.
    pub fn start(
        &self,
        now: u64,
        ephemeral: Secret,
        salt: Salt,
    ) -> Result<(Pending, Vec<u8>), Error> {
        let local = &self.local;
        let public = X25519.pubkey_from_secret(local.secret);
        let credential = ParsedCredential::from_bytes(local.credential)?;
        let (_, epoch) = local.trust.verify(&credential, &public, now)?;
        let mut auth = Plain(buffer(16 + local.credential.len())?);
        auth.0[0] = flags(&credential);
        auth.0[4..6].copy_from_slice(&epoch.to_le_bytes());
        auth.0[8..16].copy_from_slice(&*salt);
        auth.0[16..].copy_from_slice(local.credential);
        let mut msg1 = buffer(144 + local.credential.len())?;
        let mut sym = SymmetricState::initialize(PROLOGUE);
        sym.mix_hash(&self.server_pin);
        sym.send_first(&X25519, &ephemeral, local.secret, &public, &self.server_pin, &mut msg1)?;
        sym.encrypt_and_hash(&auth.0, &mut msg1[96..])?;
        let pending = Pending {
            sym,
            ephemeral,
            server_pin: self.server_pin,
            policy_domain: self.policy_domain,
            credential_hash: blake3_hash(local.credential),
        };
        Ok((pending, msg1))
    }
}

impl Pending {
    /// Reacquire current local state after receiving the entire reply.
    pub fn finish(mut self, client: &Client<'_>, now: u64, msg2: &[u8]) -> Result<Outcome, Error> {
        if !(240..=MAX_MSG2).contains(&msg2.len()) {
            return Err(Error::Length);
        }
        let local = &client.local;
        if client.server_pin != self.server_pin
            || client.policy_domain != self.policy_domain
            || local.credential.len() > MAX_CREDENTIAL_LEN
            || blake3_hash(local.credential) != self.credential_hash
        {
            return Err(Error::Denied);
        }
        let re = msg2[..32].try_into().unwrap();
        self.sym.second(&X25519, re, (&self.ephemeral, re), (local.secret, re), local.psk)?;
        let mut grant = Plain(buffer(msg2.len() - 64)?);
        self.sym.decrypt_and_hash(&msg2[32..], &mut grant.0)?;
        let credential = ParsedCredential::from_bytes(local.credential)?;
        let public = X25519.pubkey_from_secret(local.secret);
        let (verified, epoch) = local.trust.verify(&credential, &public, now)?;
        let parsed = Grant::check(&grant.0, &verified, self.policy_domain)?;
        if self.policy_domain == local.trust.pin.domain && parsed.server_epoch < epoch {
            return Err(Error::Grant);
        }
        Ok(Outcome {
            session_secret: self.sym.split_session_secret(),
            peer_static_pub: self.server_pin,
            grant,
        })
    }
}

/// Values from the current serving policy and locally selected Roads route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub domain: Domain,
    pub sequence: u64,
    pub provider_slot: u16,
}

pub struct Server<'a> {
    pub local: Local<'a>,
    /// None selects the serving domain itself (slot 0).
    pub foreign: Option<Trust<'a>>,
    pub policy: Policy,
}

/// The only way to approve a request is to bind an explicit decision to this verified peer.
pub struct Request<'a> {
    peer: &'a VerifiedCredential<'a>,
    policy: Policy,
    server_epoch: u16,
}

pub struct Decision<'a> {
    peer: &'a VerifiedCredential<'a>,
    grant: Plain,
}

impl<'a> Request<'a> {
    pub fn peer(&self) -> &'a VerifiedCredential<'a> {
        self.peer
    }
    pub fn policy(&self) -> Policy {
        self.policy
    }
    pub fn server_epoch(&self) -> u16 {
        self.server_epoch
    }

    /// Call only after service authorization. Pass the actual policy result's fields.
    pub fn allow(
        self,
        origin: Principal,
        certificates: (CertificateRef, Option<CertificateRef>),
        slot: u16,
        sequence: u64,
        effective: (Domain, &IdSet64),
    ) -> Result<Decision<'a>, Error> {
        let peer = self.peer;
        let (domain, groups) = effective;
        if self.policy != (Policy { domain, sequence, provider_slot: slot })
            || origin != peer.principal()
            || certificates
                != (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference))
        {
            return Err(Error::Denied);
        }
        let len = groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes {
            return Err(Error::Length);
        }
        let mut grant = Plain(buffer(PREFIX + len)?);
        groups.encode_into(&mut grant.0[PREFIX..])?;
        check_groups(&grant.0[PREFIX..], peer, domain)?;
        Ok(Decision { peer, grant })
    }
}

fn check_groups(
    frame: &[u8],
    peer: &VerifiedCredential<'_>,
    domain: Domain,
) -> Result<IdSet64, Error> {
    let groups = IdSet64::decode_exact(frame, GROUP_LIMITS)?;
    if domain == peer.leaf().fields.reference.domain
        && !groups.difference(peer.granted_groups()).is_empty()
    {
        return Err(Error::Denied);
    }
    Ok(groups)
}

fn header(
    peer: &VerifiedCredential<'_>,
    domain: Domain,
    epoch: u16,
    frame: &[u8],
) -> Result<[u8; 112], Error> {
    let mut h = [0; 112];
    h[..8].copy_from_slice(b"R9GRANT2");
    h[8..12].copy_from_slice(&((PREFIX + frame.len()) as u32).to_le_bytes());
    h[12] = match peer.principal() {
        Principal::Node(..) => 1,
        Principal::User(_, uid) => {
            h[56..64].copy_from_slice(&uid.get().to_le_bytes());
            3
        }
        Principal::Anonymous => return Err(Error::Denied),
    };
    h[14..16].copy_from_slice(&epoch.to_le_bytes());
    let leaf = peer.leaf().fields.reference;
    h[16..32].copy_from_slice(&leaf.domain.0);
    h[32..48].copy_from_slice(leaf.issuer_id.as_bytes());
    h[48..56].copy_from_slice(&leaf.serial.get().to_le_bytes());
    h[64..80].copy_from_slice(&domain.0);
    let mut digest = Blake3::new();
    digest.update(b"r9 mesh groups\0");
    digest.update(&domain.0);
    digest.update(frame);
    h[80..112].copy_from_slice(&digest.finalize());
    Ok(h)
}

/// Checked contents of an authenticated grant. An opaque token is not proof by itself.
pub struct Grant<'a> {
    pub server_epoch: u16,
    pub token: &'a [u8; 32],
    pub effective: IdSet64,
}

impl<'a> Grant<'a> {
    pub fn check(
        bytes: &'a [u8],
        peer: &VerifiedCredential<'_>,
        domain: Domain,
    ) -> Result<Self, Error> {
        if !(PREFIX + 32..=MAX_GRANT).contains(&bytes.len()) {
            return Err(Error::Length);
        }
        let server_epoch = u16::from_le_bytes([bytes[14], bytes[15]]);
        let frame = &bytes[PREFIX..];
        let token: &[u8; 32] = bytes[112..144].try_into().unwrap();
        if server_epoch == 0
            || (peer.leaf().fields.reference.domain == domain && !covers(peer, server_epoch))
            || bytes[..112] != header(peer, domain, server_epoch, frame)?
            || ct_eq(token, &[0; 32])
        {
            return Err(Error::Grant);
        }
        Ok(Self { server_epoch, token, effective: check_groups(frame, peer, domain)? })
    }
}

impl Server<'_> {
    /// Both secrets must be independently fresh. The callback may run once, after all Msg1 checks.
    pub fn respond(
        &self,
        now: u64,
        ephemeral: Secret,
        token_key: Secret,
        msg1: &[u8],
        authorize: impl for<'a> FnOnce(Request<'a>) -> Result<Decision<'a>, Error>,
    ) -> Result<(Vec<u8>, ServerOutcome), Error> {
        if !(448..=MAX_MSG1).contains(&msg1.len()) {
            return Err(Error::Length);
        }
        let local = &self.local;
        let domain = self.policy.domain;
        if domain != local.trust.pin.domain {
            return Err(Error::Denied);
        }
        let origin = match (self.foreign, self.policy.provider_slot) {
            (None, 0) => local.trust,
            (Some(trust), slot) if slot != 0 && trust.pin.domain != domain => trust,
            _ => return Err(Error::Denied),
        };
        let public = X25519.pubkey_from_secret(local.secret);
        let mut sym = SymmetricState::initialize(PROLOGUE);
        sym.mix_hash(&public);
        let (re, rs) = sym.receive_first(&X25519, local.secret, msg1)?;
        let mut auth = Plain(buffer(msg1.len() - 128)?);
        sym.decrypt_and_hash(&msg1[96..], &mut auth.0)?;
        let bytes = &auth.0[16..];
        let credential = ParsedCredential::from_bytes(bytes)?;
        let client_epoch = u16::from_le_bytes([auth.0[4], auth.0[5]]);
        if auth.0[0] != flags(&credential)
            || auth.0[1..4] != [0; 3]
            || auth.0[6..8] != [0; 2]
            || client_epoch == 0
        {
            return Err(Error::Metadata);
        }
        let (peer, epoch) = origin.verify(&credential, &rs, now)?;
        if client_epoch > epoch || !covers(&peer, client_epoch) {
            return Err(Error::Metadata);
        }
        let server_epoch = {
            let own = ParsedCredential::from_bytes(local.credential)?;
            let (server, epoch) = local.trust.verify(&own, &public, now)?;
            if !matches!(server.principal(), Principal::Node(..)) {
                return Err(Error::Denied);
            }
            epoch
        };
        let Decision { peer, mut grant } =
            authorize(Request { peer: &peer, policy: self.policy, server_epoch })?;
        let prefix = header(peer, domain, server_epoch, &grant.0[PREFIX..])?;
        grant.0[..112].copy_from_slice(&prefix);
        let mut context = [0; 176];
        context[..112].copy_from_slice(&prefix);
        context[112..144].copy_from_slice(&blake3_hash(bytes));
        context[144..].copy_from_slice(&sym.h);
        let token = Secret::new(keyed_tag(&token_key, b"r9 mesh grant v2\0", &context));
        if ct_eq(&token[..], &[0; 32]) {
            return Err(Error::Grant);
        }
        grant.0[112..144].copy_from_slice(&*token);
        let mut msg2 = buffer(64 + grant.0.len())?;
        let e = X25519.pubkey_from_secret(&ephemeral);
        msg2[..32].copy_from_slice(&e);
        sym.second(&X25519, &e, (&ephemeral, &re), (&ephemeral, &rs), local.psk)?;
        sym.encrypt_and_hash(&grant.0, &mut msg2[32..])?;
        let outcome =
            Outcome { session_secret: sym.split_session_secret(), peer_static_pub: rs, grant };
        Ok((msg2, ServerOutcome { outcome, auth }))
    }
}
