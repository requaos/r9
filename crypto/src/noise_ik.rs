//! noise_ik — the `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` handshake
//! (DIST-14, `docs/factotum-mesh-bringup.md` §4 and
//! `docs/meshcerts_roaringbitmap_crl_integration.md` §2).
//!
//! Message 1 is 296 bytes (`e_c[32]`, sealed `s_c[64]`, sealed
//! `ClientAuthPayload[200]`); Message 2 is 112 bytes (`e_s[32]`, sealed
//! `CapGrant[80]`).  The symmetric state follows the Noise chaining rules:
//! `ck`/`k` are HKDF-expanded from each DH mix, a PSK mix also hashes a
//! derived `temp_h`, and AEAD tags are Keyed BLAKE3 under
//! `"r9 noise aead"` over `H(h || ciphertext)`.  Every secret is
//! `Zeroizing`; the ephemeral scalars are scrubbed on the outcome.
//!
//! The curve backend is behind [`Dh25519`]; callers never name
//! `x25519-dalek` (Phase 3 D-18).  All-zero X25519 outputs are refused as
//! low-order points, as RFC 7748 §6.1 requires.

use zeroize::{Zeroize, Zeroizing};

use crate::cert::{CertError, MeshCert, MESH_CERT_LEN};
use crate::mac::Blake3;

/// The Noise protocol name, exactly as the RFC and docs spell it.
pub const NOISE_PROTOCOL_NAME: &[u8] = b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3";
/// The 168-byte `ClientAuthPayload` (16-byte metadata + 152-byte `MeshCert`).
pub const CLIENT_AUTH_PAYLOAD_LEN: usize = 16 + MESH_CERT_LEN;
/// The 48-byte `CapGrant`.
pub const CAP_GRANT_LEN: usize = 48;
/// Message 1: ephemeral public + sealed static public + sealed auth payload.
pub const MSG1_LEN: usize = 32 + (32 + 32) + (CLIENT_AUTH_PAYLOAD_LEN + 32);
/// Message 2: ephemeral public + sealed `CapGrant`.
pub const MSG2_LEN: usize = 32 + (CAP_GRANT_LEN + 32);

/// The `ClientAuthPayload.auth_flags` bit that says a certificate follows.
pub const AUTH_FLAG_HAS_CERT: u8 = 0x01;

/// X25519 operations behind r9's own byte-array API.
pub trait Dh25519 {
    /// The public key for a 32-byte secret scalar.
    fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32];
    /// The shared secret, or `None` for the all-zero low-order point.
    fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>>;
}

/// The pinned `x25519-dalek` backend.
#[derive(Copy, Clone, Debug, Default)]
pub struct X25519;

impl Dh25519 for X25519 {
    fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32] {
        x25519_dalek::x25519(*secret, x25519_dalek::X25519_BASEPOINT_BYTES)
    }

    fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>> {
        let shared = Zeroizing::new(x25519_dalek::x25519(*secret, *peer_pub));
        if ct_eq(&shared[..], &[0u8; 32]) {
            None
        } else {
            Some(shared)
        }
    }
}

/// The Noise refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum NoiseError {
    /// A buffer had the wrong fixed length.
    BufferSizeMismatch,
    /// A DH output was the all-zero low-order point.
    LowOrderPoint,
    /// An AEAD tag did not verify.
    MacVerificationFailed,
    /// A method was called in the wrong state.
    InvalidStateTransition,
    /// The client auth payload's reserved bytes or certificate were malformed.
    MalformedAuthPayload,
    /// The carried certificate was malformed or inconsistent.
    Certificate(CertError),
}

/// The 168-byte plaintext encrypted in Message 1 after `es` and `ss`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClientAuthPayload {
    /// 0: `AUTH_FLAG_HAS_CERT` or 0 in pinned-static mode.
    pub auth_flags: u8,
    /// 1..4: zero.
    pub reserved: [u8; 3],
    /// 4..6: the initiator's observed domain epoch.
    pub client_epoch_le: [u8; 2],
    /// 6..8: requested mount policy flags.
    pub mount_flags_le: [u8; 2],
    /// 8..16: fresh per-mount client entropy.
    pub nonce_salt: [u8; 8],
    /// 16..168: the initiator's Ed25519 `MeshCert`.
    pub cert: MeshCert,
}

const _: () = assert!(core::mem::size_of::<ClientAuthPayload>() == CLIENT_AUTH_PAYLOAD_LEN);
const _: () = assert!(core::mem::align_of::<ClientAuthPayload>() == 1);

impl ClientAuthPayload {
    /// The 168-byte wire form.
    pub fn to_bytes(&self) -> [u8; CLIENT_AUTH_PAYLOAD_LEN] {
        let mut out = [0u8; CLIENT_AUTH_PAYLOAD_LEN];
        out[0] = self.auth_flags;
        out[1..4].copy_from_slice(&self.reserved);
        out[4..6].copy_from_slice(&self.client_epoch_le);
        out[6..8].copy_from_slice(&self.mount_flags_le);
        out[8..16].copy_from_slice(&self.nonce_salt);
        out[16..168].copy_from_slice(&self.cert.to_bytes());
        out
    }

    /// Decode the 168-byte wire form.
    pub fn from_bytes(buf: &[u8; CLIENT_AUTH_PAYLOAD_LEN]) -> Result<ClientAuthPayload, NoiseError> {
        if buf[1..4] != [0u8; 3] {
            return Err(NoiseError::MalformedAuthPayload);
        }
        let cert = MeshCert::from_bytes(&buf[16..168]).map_err(NoiseError::Certificate)?;
        Ok(ClientAuthPayload {
            auth_flags: buf[0],
            reserved: [0; 3],
            client_epoch_le: [buf[4], buf[5]],
            mount_flags_le: [buf[6], buf[7]],
            nonce_salt: [buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]],
            cert,
        })
    }

    /// Whether a certificate is present.
    pub const fn has_cert(&self) -> bool {
        (self.auth_flags & AUTH_FLAG_HAS_CERT) != 0
    }
}

/// The 48-byte capability grant encrypted in Message 2.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CapGrant {
    /// 0..32: the `EXT_CAP_TOKEN` (Keyed BLAKE3 over principal + serial + epoch).
    pub cap_token: [u8; 32],
    /// 32..36: the authenticated client id / UID.
    pub principal_uid_le: [u8; 4],
    /// 36..40: the initiator's certificate serial for live CRL checks.
    pub cert_serial_le: [u8; 4],
    /// 40..48: the authorized group / volume bitmask.
    pub groups_mask_le: [u8; 8],
}

const _: () = assert!(core::mem::size_of::<CapGrant>() == CAP_GRANT_LEN);
const _: () = assert!(core::mem::align_of::<CapGrant>() == 1);

impl CapGrant {
    /// The 48-byte wire form.
    pub fn to_bytes(&self) -> [u8; CAP_GRANT_LEN] {
        let mut out = [0u8; CAP_GRANT_LEN];
        out[0..32].copy_from_slice(&self.cap_token);
        out[32..36].copy_from_slice(&self.principal_uid_le);
        out[36..40].copy_from_slice(&self.cert_serial_le);
        out[40..48].copy_from_slice(&self.groups_mask_le);
        out
    }

    /// Decode the 48-byte wire form.
    pub fn from_bytes(buf: &[u8; CAP_GRANT_LEN]) -> CapGrant {
        CapGrant {
            cap_token: buf[0..32].try_into().expect("the cap token is 32 bytes"),
            principal_uid_le: buf[32..36].try_into().expect("the principal is 4 bytes"),
            cert_serial_le: buf[36..40].try_into().expect("the serial is 4 bytes"),
            groups_mask_le: buf[40..48].try_into().expect("the groups mask is 8 bytes"),
        }
    }
}

/// The handshake's output: the session secret, the peer identity and the grant.
pub struct HandshakeOutcome {
    /// `S_session`, scrubbed on drop.
    pub session_secret: Zeroizing<[u8; 32]>,
    /// The peer's X25519 static public key.
    pub peer_static_pub: [u8; 32],
    /// `BLAKE3_128("r9 mesh node id" || peer_static_pub)`.
    pub peer_node_id: [u8; 16],
    /// The capability grant the responder issued.
    pub cap_grant: CapGrant,
}

/// `BLAKE3_128("r9 mesh node id" || pubkey)`.
pub fn node_id_from_pubkey(pubkey: &[u8; 32]) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(b"r9 mesh node id");
    hasher.update(pubkey);
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// The Noise symmetric state.
struct SymmetricState {
    ck: Zeroizing<[u8; 32]>,
    h: [u8; 32],
    k: Option<Zeroizing<[u8; 32]>>,
    n: u64,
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
        crate::page::chacha20_xor(&k, &nonce, 1, ct)
            .map_err(|_| NoiseError::BufferSizeMismatch)?;

        let mut mac_subkey = Zeroizing::new([0u8; 32]);
        crate::page::chacha20_xor(&k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let tag = keyed_tag(&mac_subkey, b"r9 noise aead", &digest);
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
        crate::page::chacha20_xor(&k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let expected = keyed_tag(&mac_subkey, b"r9 noise aead", &digest);
        if !ct_eq(&expected, wire_tag) {
            return Err(NoiseError::MacVerificationFailed);
        }
        out_plain.copy_from_slice(ct);
        crate::page::chacha20_xor(&k, &nonce, 1, out_plain)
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

/// The initiator (`role=client`) state.
pub struct InitiatorHandshake {
    sym: SymmetricState,
    local_static_sec: Zeroizing<[u8; 32]>,
    local_static_pub: [u8; 32],
    local_ephem_sec: Zeroizing<[u8; 32]>,
    remote_static_pub: [u8; 32],
    psk: Zeroizing<[u8; 32]>,
    msg1_sent: bool,
    poisoned: bool,
}

impl InitiatorHandshake {
    /// Start an initiator for `prologue` and the four 32-byte inputs.
    #[allow(clippy::too_many_arguments)]
    pub fn new<D: Dh25519>(
        dh: &D,
        prologue: &[u8],
        local_static_sec: [u8; 32],
        local_ephem_sec: [u8; 32],
        remote_static_pub: [u8; 32],
        psk: [u8; 32],
    ) -> InitiatorHandshake {
        let mut sym = SymmetricState::initialize(prologue);
        sym.mix_hash(&remote_static_pub);
        let local_static_pub = dh.pubkey_from_secret(&local_static_sec);
        InitiatorHandshake {
            sym,
            local_static_sec: Zeroizing::new(local_static_sec),
            local_static_pub,
            local_ephem_sec: Zeroizing::new(local_ephem_sec),
            remote_static_pub,
            psk: Zeroizing::new(psk),
            msg1_sent: false,
            poisoned: false,
        }
    }

    /// Write the 296-byte Message 1.
    pub fn write_msg1<D: Dh25519>(
        &mut self,
        dh: &D,
        auth_payload: &ClientAuthPayload,
        out: &mut [u8; MSG1_LEN],
    ) -> Result<(), NoiseError> {
        if self.msg1_sent || self.poisoned {
            return Err(NoiseError::InvalidStateTransition);
        }
        let result = (|| {
            let ephem_pub = dh.pubkey_from_secret(&self.local_ephem_sec);
            out[0..32].copy_from_slice(&ephem_pub);
            self.sym.mix_hash(&ephem_pub);

            let es = dh
                .dh(&self.local_ephem_sec, &self.remote_static_pub)
                .ok_or(NoiseError::LowOrderPoint)?;
            self.sym.mix_key(&es);

            self.sym.encrypt_and_hash(&self.local_static_pub, &mut out[32..96])?;

            let ss = dh
                .dh(&self.local_static_sec, &self.remote_static_pub)
                .ok_or(NoiseError::LowOrderPoint)?;
            self.sym.mix_key(&ss);

            let plain = Zeroizing::new(auth_payload.to_bytes());
            self.sym.encrypt_and_hash(&plain[..], &mut out[96..MSG1_LEN])?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.msg1_sent = true;
                Ok(())
            }
            Err(e) => {
                self.poisoned = true;
                out.zeroize();
                Err(e)
            }
        }
    }

    /// Read the 112-byte Message 2 and finish.
    pub fn read_msg2<D: Dh25519>(
        mut self,
        dh: &D,
        msg2: &[u8; MSG2_LEN],
    ) -> Result<HandshakeOutcome, NoiseError> {
        if !self.msg1_sent || self.poisoned {
            return Err(NoiseError::InvalidStateTransition);
        }
        let peer_ephem_pub: [u8; 32] =
            msg2[0..32].try_into().expect("the peer ephemeral is 32 bytes");
        self.sym.mix_hash(&peer_ephem_pub);

        let ee = dh.dh(&self.local_ephem_sec, &peer_ephem_pub).ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&ee);

        let se = dh
            .dh(&self.local_static_sec, &peer_ephem_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&se);

        self.sym.mix_key_and_hash(&self.psk);

        let mut raw_grant = Zeroizing::new([0u8; CAP_GRANT_LEN]);
        self.sym.decrypt_and_hash(&msg2[32..MSG2_LEN], &mut raw_grant[..])?;

        let session_secret = self.sym.split_session_secret();
        let peer_node_id = node_id_from_pubkey(&self.remote_static_pub);
        Ok(HandshakeOutcome {
            session_secret,
            peer_static_pub: self.remote_static_pub,
            peer_node_id,
            cap_grant: CapGrant::from_bytes(&raw_grant),
        })
    }
}

/// The responder (`role=server`) state.
pub struct ResponderHandshake {
    sym: SymmetricState,
    local_static_sec: Zeroizing<[u8; 32]>,
    local_ephem_sec: Zeroizing<[u8; 32]>,
    psk: Zeroizing<[u8; 32]>,
    peer_ephem_pub: Option<[u8; 32]>,
    peer_static_pub: Option<[u8; 32]>,
    msg1_read_attempted: bool,
}

impl ResponderHandshake {
    /// Start a responder for `prologue` and its three 32-byte inputs.
    pub fn new<D: Dh25519>(
        dh: &D,
        prologue: &[u8],
        local_static_sec: [u8; 32],
        local_ephem_sec: [u8; 32],
        psk: [u8; 32],
    ) -> ResponderHandshake {
        let mut sym = SymmetricState::initialize(prologue);
        let local_static_pub = dh.pubkey_from_secret(&local_static_sec);
        sym.mix_hash(&local_static_pub);
        ResponderHandshake {
            sym,
            local_static_sec: Zeroizing::new(local_static_sec),
            local_ephem_sec: Zeroizing::new(local_ephem_sec),
            psk: Zeroizing::new(psk),
            peer_ephem_pub: None,
            peer_static_pub: None,
            msg1_read_attempted: false,
        }
    }

    /// Read Message 1: return the initiator's static key and auth payload.
    pub fn read_msg1<D: Dh25519>(
        &mut self,
        dh: &D,
        msg1: &[u8; MSG1_LEN],
    ) -> Result<([u8; 32], ClientAuthPayload), NoiseError> {
        if self.msg1_read_attempted || self.peer_static_pub.is_some() {
            return Err(NoiseError::InvalidStateTransition);
        }
        self.msg1_read_attempted = true;
        let re: [u8; 32] = msg1[0..32].try_into().expect("the initiator ephemeral is 32 bytes");
        self.sym.mix_hash(&re);

        let es = dh.dh(&self.local_static_sec, &re).ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&es);

        let mut initiator_static_pub = [0u8; 32];
        self.sym.decrypt_and_hash(&msg1[32..96], &mut initiator_static_pub)?;

        let ss = dh
            .dh(&self.local_static_sec, &initiator_static_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&ss);

        let mut raw_auth = Zeroizing::new([0u8; CLIENT_AUTH_PAYLOAD_LEN]);
        self.sym.decrypt_and_hash(&msg1[96..MSG1_LEN], &mut raw_auth[..])?;
        let auth_payload = ClientAuthPayload::from_bytes(&raw_auth)?;
        if auth_payload.has_cert()
            && !ct_eq(&auth_payload.cert.static_x25519_pub, &initiator_static_pub)
        {
            return Err(NoiseError::Certificate(CertError::PublicKeyMismatch));
        }
        self.peer_ephem_pub = Some(re);
        self.peer_static_pub = Some(initiator_static_pub);
        Ok((initiator_static_pub, auth_payload))
    }

    /// Write the 112-byte Message 2 and finish.
    pub fn write_msg2<D: Dh25519>(
        mut self,
        dh: &D,
        grant: &CapGrant,
        out: &mut [u8; MSG2_LEN],
    ) -> Result<HandshakeOutcome, NoiseError> {
        let re = self.peer_ephem_pub.ok_or(NoiseError::InvalidStateTransition)?;
        let rs = self.peer_static_pub.ok_or(NoiseError::InvalidStateTransition)?;

        let ephem_pub = dh.pubkey_from_secret(&self.local_ephem_sec);
        out[0..32].copy_from_slice(&ephem_pub);
        self.sym.mix_hash(&ephem_pub);

        let ee = dh.dh(&self.local_ephem_sec, &re).ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&ee);

        // `se` is the initiator's static key with the responder's *ephemeral*
        // key, the same DH the initiator computes with its static secret and
        // this message's ephemeral public key.
        let se = dh.dh(&self.local_ephem_sec, &rs).ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(&se);

        self.sym.mix_key_and_hash(&self.psk);

        let raw_grant = Zeroizing::new(grant.to_bytes());
        self.sym.encrypt_and_hash(&raw_grant[..], &mut out[32..MSG2_LEN])?;

        let session_secret = self.sym.split_session_secret();
        let peer_node_id = node_id_from_pubkey(&rs);
        Ok(HandshakeOutcome {
            session_secret,
            peer_static_pub: rs,
            peer_node_id,
            cap_grant: *grant,
        })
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

/// Constant-time byte equality with no early exit.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b) {
        acc |= x ^ y;
    }
    acc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_ik_node_id_is_the_first_16_bytes_of_the_labelled_blake3() {
        let pubkey = X25519.pubkey_from_secret(&[0x21; 32]);
        let id = node_id_from_pubkey(&pubkey);
        let mut hasher = Blake3::new();
        hasher.update(b"r9 mesh node id");
        hasher.update(&pubkey);
        assert_eq!(&id[..], &hasher.finalize()[..16]);
    }

    #[test]
    fn noise_ik_rejects_the_all_zero_low_order_point() {
        assert!(X25519.dh(&[0x22; 32], &[0u8; 32]).is_none());
    }

    #[test]
    fn failed_write_msg1_poisons_initiator_state() {
        let mut init = InitiatorHandshake::new(
            &X25519,
            b"r9-test",
            [0x11; 32],
            [0x22; 32],
            [0u8; 32], // low-order remote static pubkey triggers LowOrderPoint after mix_hash
            [0x33; 32],
        );
        let auth = ClientAuthPayload {
            auth_flags: 0,
            reserved: [0; 3],
            client_epoch_le: [0; 2],
            mount_flags_le: [0; 2],
            nonce_salt: [0; 8],
            cert: MeshCert::empty(),
        };
        let mut msg1 = [0u8; MSG1_LEN];
        assert_eq!(init.write_msg1(&X25519, &auth, &mut msg1), Err(NoiseError::LowOrderPoint));
        assert_eq!(
            init.write_msg1(&X25519, &auth, &mut msg1),
            Err(NoiseError::InvalidStateTransition),
            "second write_msg1 after partial mutation must be refused"
        );
    }

    #[test]
    fn failed_read_msg1_poisons_responder_state() {
        let mut resp = ResponderHandshake::new(&X25519, b"r9-test", [0x44; 32], [0x55; 32], [0x66; 32]);
        let bad_msg1 = [0x77u8; MSG1_LEN];
        assert_eq!(resp.read_msg1(&X25519, &bad_msg1), Err(NoiseError::MacVerificationFailed));
        assert_eq!(
            resp.read_msg1(&X25519, &bad_msg1),
            Err(NoiseError::InvalidStateTransition),
            "second read_msg1 after partial mutation must be refused"
        );
    }
}
