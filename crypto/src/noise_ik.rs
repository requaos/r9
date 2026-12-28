//! Canonical certified Noise IK. All state is per attempt; transport framing lives outside Noise.
//!
//! The symmetric state follows the Noise chaining rules: `ck`/`k` are HKDF-expanded
//! from each DH mix, and a PSK mix also hashes a derived `temp_h`. ChaCha20 block zero
//! supplies the BLAKE3 key for `"r9 noise aead" || H(h || ciphertext)`; encryption
//! starts at block one. Msg1 is `144 + credential` bytes (sealed metadata +
//! `R9CRED\0\0` credential); Msg2 is `64 + grant` bytes (`R9GRANT\0` 144-byte prefix
//! plus exactly one effective `R9IDSET\0` frame).

use alloc::vec::Vec;
use zeroize::{Zeroize, Zeroizing};

use crate::identity::{
    CertificateRef, CredentialError, CrlError, CrlState, Domain, GROUP_LABEL, GROUP_LIMITS,
    MAX_CREDENTIAL_LEN, ParsedCredential, Principal, RootPin, VerifiedCredential,
};
pub use crate::key::{Dh25519, X25519};
pub use crate::mac::node_id_from_pubkey;
use crate::mac::{Blake3, ct_eq};
use ds::idset64::{self, IdSet64};

/// Canonical Noise/grant wire constants. Consumers import these instead of repeating them.
pub mod wire {
    use crate::identity::{GROUP_LIMITS, MAX_CREDENTIAL_LEN};

    /// The Noise protocol name, exactly as the RFC and docs spell it.
    pub const NOISE_PROTOCOL_NAME: &[u8] = b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3";
    /// The handshake prologue; transport framing is bound outside Noise.
    pub const PROLOGUE: &[u8] = b"9P2000.aead/factotum";
    /// The node-ID domain label.
    pub const NODE_ID_LABEL: &[u8] = crate::mac::NODE_ID_DOMAIN;
    /// The AEAD tag domain label.
    pub const AEAD_LABEL: &[u8] = b"r9 noise aead";
    /// The capability grant magic.
    pub const GRANT_MAGIC: &[u8; 8] = b"R9GRANT\0";
    /// The grant's fixed signed prefix (including the token).
    pub const GRANT_PREFIX_LEN: usize = 144;
    /// The capability token domain label.
    pub const GRANT_LABEL: &[u8] = b"r9 mesh grant\0";
    /// Minimum grant: empty canonical set.
    pub const MIN_GRANT: usize = GRANT_PREFIX_LEN + 32;
    /// Maximum grant: 144-byte prefix plus one 65,536-byte canonical set.
    pub const MAX_GRANT: usize = GRANT_PREFIX_LEN + GROUP_LIMITS.bytes;
    /// Minimum Msg1: empty-set direct credential.
    pub const MIN_MSG1: usize = 144 + 16 + 256 + 32;
    /// Maximum Msg1: delegated credential at its maximum size.
    pub const MAX_MSG1: usize = 144 + MAX_CREDENTIAL_LEN;
    /// Minimum Msg2: empty-set grant.
    pub const MIN_MSG2: usize = 64 + MIN_GRANT;
    /// Maximum Msg2: maximum grant.
    pub const MAX_MSG2: usize = 64 + MAX_GRANT;
    /// Fixed ClientDone size.
    pub const CLIENT_DONE_LEN: usize = 80;
    /// Minimum ServerDone: shared result plus minimum grant and direct credential.
    pub const MIN_SERVER_DONE: usize = CLIENT_DONE_LEN + MIN_GRANT + 16 + 256 + 32;
    /// Maximum ServerDone: shared result plus maximum grant and credential.
    pub const MAX_SERVER_DONE: usize = CLIENT_DONE_LEN + MAX_GRANT + MAX_CREDENTIAL_LEN;
}

pub use wire::{
    AEAD_LABEL, CLIENT_DONE_LEN, GRANT_LABEL, GRANT_MAGIC, GRANT_PREFIX_LEN, MAX_GRANT, MAX_MSG1,
    MAX_MSG2, MAX_SERVER_DONE, MIN_GRANT, MIN_MSG1, MIN_MSG2, MIN_SERVER_DONE, NODE_ID_LABEL,
    NOISE_PROTOCOL_NAME, PROLOGUE,
};

#[cfg(test)]
mod tests;

pub type Secret = Zeroizing<[u8; 32]>;
pub type Salt = Zeroizing<[u8; 8]>;

/// Lower-level symmetric/AEAD refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum NoiseError {
    /// A buffer had the wrong length.
    BufferSizeMismatch,
    /// A DH output was the all-zero low-order point.
    LowOrderPoint,
    /// An AEAD tag did not verify.
    MacVerificationFailed,
    /// A method was called in the wrong state.
    InvalidStateTransition,
}

/// Canonical certified exchange refusals.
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
    const HAS_CERT: u8 = 0x01;
    const HAS_CHAIN: u8 = 0x02;
    HAS_CERT | if credential.authority().is_some() { HAS_CHAIN } else { 0 }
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
            credential_hash: crate::mac::blake3_hash(local.credential),
        };
        Ok((pending, msg1))
    }
}

impl Pending {
    /// Reacquire current local state after receiving the entire reply.
    pub fn finish(mut self, client: &Client<'_>, now: u64, msg2: &[u8]) -> Result<Outcome, Error> {
        if !(MIN_MSG2..=MAX_MSG2).contains(&msg2.len()) {
            return Err(Error::Length);
        }
        let local = &client.local;
        if client.server_pin != self.server_pin
            || client.policy_domain != self.policy_domain
            || local.credential.len() > MAX_CREDENTIAL_LEN
            || crate::mac::blake3_hash(local.credential) != self.credential_hash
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
        let mut grant = Plain(buffer(GRANT_PREFIX_LEN + len)?);
        groups.encode_into(&mut grant.0[GRANT_PREFIX_LEN..])?;
        check_groups(&grant.0[GRANT_PREFIX_LEN..], peer, domain)?;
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
    h[..8].copy_from_slice(GRANT_MAGIC);
    let total = u32::try_from(GRANT_PREFIX_LEN + frame.len()).map_err(|_| Error::Length)?;
    h[8..12].copy_from_slice(&total.to_le_bytes());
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
    digest.update(GROUP_LABEL);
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
        if !(MIN_GRANT..=MAX_GRANT).contains(&bytes.len()) {
            return Err(Error::Length);
        }
        let server_epoch = u16::from_le_bytes([bytes[14], bytes[15]]);
        let frame = &bytes[GRANT_PREFIX_LEN..];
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
        if !(MIN_MSG1..=MAX_MSG1).contains(&msg1.len()) {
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
        let prefix = header(peer, domain, server_epoch, &grant.0[GRANT_PREFIX_LEN..])?;
        grant.0[..112].copy_from_slice(&prefix);
        let mut context = [0; 176];
        context[..112].copy_from_slice(&prefix);
        context[112..144].copy_from_slice(&crate::mac::blake3_hash(bytes));
        context[144..].copy_from_slice(&sym.h);
        let token = Secret::new(keyed_tag(&token_key, GRANT_LABEL, &context));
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

/// The Noise symmetric state.
struct SymmetricState {
    ck: Zeroizing<[u8; 32]>,
    h: [u8; 32],
    k: Option<Zeroizing<[u8; 32]>>,
    n: u64,
}

impl Drop for SymmetricState {
    fn drop(&mut self) {
        self.h.zeroize();
    }
}

impl SymmetricState {
    fn initialize(prologue: &[u8]) -> SymmetricState {
        let init_h = pair(NOISE_PROTOCOL_NAME, b"");
        let h = pair(&init_h, prologue);
        SymmetricState { ck: Zeroizing::new(init_h), h, k: None, n: 0 }
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.h = pair(&self.h, data);
    }

    fn send_first<D: Dh25519>(
        &mut self,
        dh: &D,
        ephemeral: &[u8; 32],
        secret: &[u8; 32],
        public: &[u8; 32],
        remote: &[u8; 32],
        out: &mut [u8],
    ) -> Result<(), NoiseError> {
        let e = dh.pubkey_from_secret(ephemeral);
        out[..32].copy_from_slice(&e);
        self.mix_hash(&e);
        self.mix_key(&*dh.dh(ephemeral, remote).ok_or(NoiseError::LowOrderPoint)?);
        self.encrypt_and_hash(public, &mut out[32..96])?;
        self.mix_key(&*dh.dh(secret, remote).ok_or(NoiseError::LowOrderPoint)?);
        Ok(())
    }

    fn receive_first<D: Dh25519>(
        &mut self,
        dh: &D,
        secret: &[u8; 32],
        msg1: &[u8],
    ) -> Result<([u8; 32], [u8; 32]), NoiseError> {
        let re: [u8; 32] = msg1[..32].try_into().unwrap();
        self.mix_hash(&re);
        self.mix_key(&*dh.dh(secret, &re).ok_or(NoiseError::LowOrderPoint)?);
        let mut rs = [0; 32];
        self.decrypt_and_hash(&msg1[32..96], &mut rs)?;
        self.mix_key(&*dh.dh(secret, &rs).ok_or(NoiseError::LowOrderPoint)?);
        Ok((re, rs))
    }

    fn second<D: Dh25519>(
        &mut self,
        dh: &D,
        responder_public: &[u8; 32],
        ee: (&[u8; 32], &[u8; 32]),
        se: (&[u8; 32], &[u8; 32]),
        psk: &[u8; 32],
    ) -> Result<(), NoiseError> {
        self.mix_hash(responder_public);
        self.mix_key(&*dh.dh(ee.0, ee.1).ok_or(NoiseError::LowOrderPoint)?);
        self.mix_key(&*dh.dh(se.0, se.1).ok_or(NoiseError::LowOrderPoint)?);
        self.mix_key_and_hash(psk);
        Ok(())
    }

    fn mix_key(&mut self, ikm: &[u8; 32]) {
        let prk = Zeroizing::new(crate::kdf::hkdf_extract(&self.ck[..], ikm));
        let mut next_ck = Zeroizing::new([0u8; 32]);
        let mut next_k = Zeroizing::new([0u8; 32]);
        expand(&prk, b"noise ck", &mut next_ck);
        expand(&prk, b"noise k", &mut next_k);
        self.ck = next_ck;
        self.k = Some(next_k);
        self.n = 0;
    }

    fn mix_key_and_hash(&mut self, psk: &[u8; 32]) {
        let prk = Zeroizing::new(crate::kdf::hkdf_extract(&self.ck[..], psk));
        let mut next_ck = Zeroizing::new([0u8; 32]);
        let mut temp_h = Zeroizing::new([0u8; 32]);
        let mut next_k = Zeroizing::new([0u8; 32]);
        expand(&prk, b"noise psk ck", &mut next_ck);
        expand(&prk, b"noise psk h", &mut temp_h);
        expand(&prk, b"noise psk k", &mut next_k);
        self.ck = next_ck;
        self.mix_hash(&temp_h[..]);
        self.k = Some(next_k);
        self.n = 0;
    }

    fn encrypt_and_hash(
        &mut self,
        plaintext: &[u8],
        out_ct_and_tag: &mut [u8],
    ) -> Result<(), NoiseError> {
        let Some(k) = self.k.as_ref() else {
            return Err(NoiseError::InvalidStateTransition);
        };
        if out_ct_and_tag.len() != plaintext.len() + 32 {
            return Err(NoiseError::BufferSizeMismatch);
        }
        let nonce = self.nonce();
        let (ct, tag_out) = out_ct_and_tag.split_at_mut(plaintext.len());
        ct.copy_from_slice(plaintext);
        crate::page::chacha20_xor(k, &nonce, 1, ct).map_err(|_| NoiseError::BufferSizeMismatch)?;

        let mut mac_subkey = Zeroizing::new([0u8; 32]);
        crate::page::chacha20_xor(k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let tag = keyed_tag(&mac_subkey, AEAD_LABEL, &digest);
        tag_out.copy_from_slice(&tag);
        self.mix_hash(out_ct_and_tag);
        self.n += 1;
        Ok(())
    }

    fn decrypt_and_hash(
        &mut self,
        ct_and_tag: &[u8],
        out_plain: &mut [u8],
    ) -> Result<(), NoiseError> {
        let Some(k) = self.k.as_ref() else {
            return Err(NoiseError::InvalidStateTransition);
        };
        if ct_and_tag.len() < 32 || out_plain.len() != ct_and_tag.len() - 32 {
            return Err(NoiseError::BufferSizeMismatch);
        }
        let nonce = self.nonce();
        let (ct, wire_tag) = ct_and_tag.split_at(out_plain.len());
        let mut mac_subkey = Zeroizing::new([0u8; 32]);
        crate::page::chacha20_xor(k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let expected = keyed_tag(&mac_subkey, AEAD_LABEL, &digest);
        if !ct_eq(&expected, wire_tag) {
            return Err(NoiseError::MacVerificationFailed);
        }
        out_plain.copy_from_slice(ct);
        crate::page::chacha20_xor(k, &nonce, 1, out_plain)
            .map_err(|_| NoiseError::BufferSizeMismatch)?;
        self.mix_hash(ct_and_tag);
        self.n += 1;
        Ok(())
    }

    fn split_session_secret(&mut self) -> Zeroizing<[u8; 32]> {
        let mut session = Zeroizing::new([0u8; 32]);
        expand(&self.ck, b"9P2000.aead S_session", &mut session);
        self.ck.zeroize();
        if let Some(k) = &mut self.k {
            k.zeroize();
        }
        session
    }

    fn nonce(&self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&self.n.to_le_bytes());
        nonce
    }
}

/// `BLAKE3(a || b)`.
fn pair(left: &[u8], right: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(left);
    hasher.update(right);
    hasher.finalize()
}

/// Keyed BLAKE3 over `domain || data`.
fn keyed_tag(key: &[u8; 32], domain: &[u8], data: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new_keyed(key);
    hasher.update(domain);
    hasher.update(data);
    hasher.finalize()
}

/// HKDF-Expand a fixed 32-byte output.
fn expand(prk: &[u8; 32], info: &[u8], out: &mut [u8; 32]) {
    crate::kdf::hkdf_expand(prk, info, out)
        .expect("a 32-byte HKDF-SHA256 expand is within the RFC 5869 limit");
}
