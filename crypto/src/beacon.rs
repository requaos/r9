//! Canonical `MeshBeacon` wire format, signing helpers, key PoP, and discovery
//! group admission pre-filter.
//!
//! `MeshBeacon` is a bounded variable-length frame: a 136-byte fixed header,
//! one canonical `R9IDSET\0` `req_groups` frame, and a 64-byte Ed25519
//! signature over `BEACON_SIGN_LABEL || TBS`. Admission is a pre-filter only;
//! it never authorizes service access.

use alloc::vec::Vec;

pub use ds::idset64::{IdSet64, Limits};

use crate::key::DalekEd25519;

pub const BEACON_MAGIC: [u8; 8] = *b"R9BEACON";
pub const BEACON_SIGN_LABEL: &[u8] = b"r9 mesh beacon sig\0";
pub const BEACON_KEY_POP_LABEL: &[u8] = b"r9 mesh beacon key pop\0";

pub const BEACON_FIXED_LEN: usize = 136;
pub const BEACON_SIG_LEN: usize = 64;
pub const BEACON_MIN_SET_LEN: usize = 32;
pub const BEACON_MAX_SET_LEN: usize = 984;
pub const BEACON_MIN_FRAME_LEN: usize = BEACON_FIXED_LEN + BEACON_MIN_SET_LEN + BEACON_SIG_LEN;
pub const BEACON_MAX_FRAME_LEN: usize = BEACON_FIXED_LEN + BEACON_MAX_SET_LEN + BEACON_SIG_LEN;
pub const BEACON_MAX_TBS_LEN: usize = BEACON_FIXED_LEN + BEACON_MAX_SET_LEN;
pub const BEACON_POP_TBS_LEN: usize = 148;

pub const BEACON_SET_LIMITS: Limits = Limits {
    bytes: 984,
    buckets: 52,
    containers: 94,
    members: 1_048_576,
    charge: 16_384,
};

pub const DEFAULT_HOP_LIMIT: u8 = 4;
pub const DEFAULT_BEACON_MS: u64 = 5_000;
pub const MESHSCALE_MAX: u32 = 1000;

pub const BEACON_OFF_MAGIC: usize = 0;
pub const BEACON_OFF_EPOCH: usize = 8;
pub const BEACON_OFF_NONCE: usize = 10;
pub const BEACON_OFF_NODE_ID: usize = 18;
pub const BEACON_OFF_DOMAIN: usize = 34;
pub const BEACON_OFF_RES_CLASS: usize = 50;
pub const BEACON_OFF_RES_INSTANCE: usize = 66;
pub const BEACON_OFF_ISSUER_ID: usize = 82;
pub const BEACON_OFF_SERIAL: usize = 98;
pub const BEACON_OFF_HOP_LIMIT: usize = 106;
pub const BEACON_OFF_ADDR_FAMILY: usize = 107;
pub const BEACON_OFF_PORT: usize = 108;
pub const BEACON_OFF_NET_ADDR: usize = 110;
pub const BEACON_OFF_FRAME_BYTES: usize = 126;
pub const BEACON_OFF_RESERVED: usize = 130;
pub const BEACON_OFF_REQ_GROUPS: usize = 136;

pub const BEACON_POP_OFF_DOMAIN: usize = 0;
pub const BEACON_POP_OFF_NODE_ID: usize = 16;
pub const BEACON_POP_OFF_X25519_PUB: usize = 32;
pub const BEACON_POP_OFF_ED25519_PUB: usize = 64;
pub const BEACON_POP_OFF_ISSUER_ID: usize = 96;
pub const BEACON_POP_OFF_ISSUER_KID: usize = 112;
pub const BEACON_POP_OFF_RESERVED: usize = 114;
pub const BEACON_POP_OFF_CHALLENGE: usize = 116;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Length,
    Magic,
    Reserved,
    Family,
    Text,
    ZeroField,
    InvalidField,
    Set,
    Signing,
    Allocation,
}

impl core::fmt::Display for WireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Length => "beacon: invalid frame length",
            Self::Magic => "beacon: bad R9BEACON magic",
            Self::Reserved => "beacon: non-zero reserved field",
            Self::Family => "beacon: bad address family",
            Self::Text => "beacon: bad class/instance text",
            Self::ZeroField => "beacon: required field is zero",
            Self::InvalidField => "beacon: invalid field",
            Self::Set => "beacon: malformed or non-canonical req_groups",
            Self::Signing => "beacon: signing failed",
            Self::Allocation => "beacon: allocation failed",
        })
    }
}

impl core::error::Error for WireError {}

fn valid_text(raw: &[u8; 16]) -> Result<&str, WireError> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(16);
    if raw[end..].iter().any(|&b| b != 0) {
        return Err(WireError::Text);
    }
    let text = &raw[..end];
    if end == 0
        || text == b"."
        || text == b".."
        || !text.iter().all(|b| b.is_ascii_graphic() && *b != b'/')
    {
        return Err(WireError::Text);
    }
    core::str::from_utf8(text).map_err(|_| WireError::Text)
}

fn valid_ed25519_public(key: &[u8; 32]) -> bool {
    if *key == [0; 32] {
        return false;
    }
    let Ok(verifying) = ed25519_dalek::VerifyingKey::from_bytes(key) else {
        return false;
    };
    if verifying.is_weak() {
        return false;
    }
    curve25519_dalek::edwards::CompressedEdwardsY(*key)
        .decompress()
        .is_some_and(|point| point.compress().to_bytes() == *key)
}

/// One canonical `R9BEACON` frame.
#[derive(Clone)]
pub struct MeshBeacon {
    pub magic: [u8; 8],
    pub epoch: u16,
    pub nonce: u64,
    pub node_id: [u8; 16],
    pub domain_hash: [u8; 16],
    pub res_class: [u8; 16],
    pub res_instance: [u8; 16],
    pub issuer_id: [u8; 16],
    pub serial: u64,
    pub hop_limit: u8,
    pub addr_family: u8,
    pub port: u16,
    pub net_addr: [u8; 16],
    pub frame_bytes: u32,
    pub reserved: [u8; 6],
    pub req_groups: IdSet64,
    pub signature: [u8; 64],
}

impl Default for MeshBeacon {
    fn default() -> Self {
        Self {
            magic: BEACON_MAGIC,
            epoch: 0,
            nonce: 0,
            node_id: [0; 16],
            domain_hash: [0; 16],
            res_class: [0; 16],
            res_instance: [0; 16],
            issuer_id: [0; 16],
            serial: 0,
            hop_limit: DEFAULT_HOP_LIMIT,
            addr_family: 6,
            port: 0,
            net_addr: [0; 16],
            frame_bytes: 0,
            reserved: [0; 6],
            req_groups: IdSet64::new(),
            signature: [0; 64],
        }
    }
}

fn sets_equal(a: &IdSet64, b: &IdSet64) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

impl PartialEq for MeshBeacon {
    fn eq(&self, other: &Self) -> bool {
        self.magic == other.magic
            && self.epoch == other.epoch
            && self.nonce == other.nonce
            && self.node_id == other.node_id
            && self.domain_hash == other.domain_hash
            && self.res_class == other.res_class
            && self.res_instance == other.res_instance
            && self.issuer_id == other.issuer_id
            && self.serial == other.serial
            && self.hop_limit == other.hop_limit
            && self.addr_family == other.addr_family
            && self.port == other.port
            && self.net_addr == other.net_addr
            && self.frame_bytes == other.frame_bytes
            && self.reserved == other.reserved
            && sets_equal(&self.req_groups, &other.req_groups)
            && self.signature == other.signature
    }
}

impl Eq for MeshBeacon {}

impl core::fmt::Debug for MeshBeacon {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MeshBeacon")
            .field("epoch", &self.epoch)
            .field("nonce", &self.nonce)
            .field("node_id", &self.node_id)
            .field("domain_hash", &self.domain_hash)
            .field("res_class", &self.res_class)
            .field("res_instance", &self.res_instance)
            .field("issuer_id", &self.issuer_id)
            .field("serial", &self.serial)
            .field("hop_limit", &self.hop_limit)
            .field("addr_family", &self.addr_family)
            .field("port", &self.port)
            .field("net_addr", &self.net_addr)
            .field("frame_bytes", &self.frame_bytes)
            .field("reserved", &self.reserved)
            .field("req_groups_len", &self.req_groups.len())
            .field("signature", &self.signature)
            .finish()
    }
}

impl MeshBeacon {
    fn validate_fields(&self) -> Result<(), WireError> {
        if self.magic != BEACON_MAGIC {
            return Err(WireError::Magic);
        }
        if self.reserved != [0; 6] {
            return Err(WireError::Reserved);
        }
        if !matches!(self.addr_family, 4 | 6 | 9) {
            return Err(WireError::Family);
        }
        valid_text(&self.res_class)?;
        valid_text(&self.res_instance)?;
        if self.node_id == [0; 16]
            || self.domain_hash == [0; 16]
            || self.issuer_id == [0; 16]
            || self.serial == 0
        {
            return Err(WireError::ZeroField);
        }
        Ok(())
    }

    fn encoded_set(&self) -> Result<Vec<u8>, WireError> {
        let len = self.req_groups.encoded_len().map_err(|_| WireError::Set)?;
        if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&len) {
            return Err(WireError::Set);
        }
        let mut set = Vec::new();
        set.try_reserve_exact(len).map_err(|_| WireError::Allocation)?;
        set.resize(len, 0);
        self.req_groups.encode_into(&mut set).map_err(|_| WireError::Set)?;
        IdSet64::decode_exact(&set, BEACON_SET_LIMITS).map_err(|_| WireError::Set)?;
        Ok(set)
    }

    fn frame_len(&self, set_len: usize) -> Result<usize, WireError> {
        let total = BEACON_FIXED_LEN
            .checked_add(set_len)
            .and_then(|n| n.checked_add(BEACON_SIG_LEN))
            .ok_or(WireError::Length)?;
        if !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&total) {
            return Err(WireError::Length);
        }
        if self.frame_bytes != 0 && self.frame_bytes as usize != total {
            return Err(WireError::Length);
        }
        Ok(total)
    }

    /// Encode the canonical signed body (fixed header plus `req_groups`).
    pub fn encode_tbs(&self) -> Result<Vec<u8>, WireError> {
        self.validate_fields()?;
        let set = self.encoded_set()?;
        let total = self.frame_len(set.len())?;
        let tbs_len = total - BEACON_SIG_LEN;
        let mut out = Vec::new();
        out.try_reserve_exact(tbs_len).map_err(|_| WireError::Allocation)?;
        out.resize(tbs_len, 0);
        out[BEACON_OFF_MAGIC..BEACON_OFF_EPOCH].copy_from_slice(&self.magic);
        out[BEACON_OFF_EPOCH..BEACON_OFF_NONCE].copy_from_slice(&self.epoch.to_le_bytes());
        out[BEACON_OFF_NONCE..BEACON_OFF_NODE_ID].copy_from_slice(&self.nonce.to_le_bytes());
        out[BEACON_OFF_NODE_ID..BEACON_OFF_DOMAIN].copy_from_slice(&self.node_id);
        out[BEACON_OFF_DOMAIN..BEACON_OFF_RES_CLASS].copy_from_slice(&self.domain_hash);
        out[BEACON_OFF_RES_CLASS..BEACON_OFF_RES_INSTANCE].copy_from_slice(&self.res_class);
        out[BEACON_OFF_RES_INSTANCE..BEACON_OFF_ISSUER_ID].copy_from_slice(&self.res_instance);
        out[BEACON_OFF_ISSUER_ID..BEACON_OFF_SERIAL].copy_from_slice(&self.issuer_id);
        out[BEACON_OFF_SERIAL..BEACON_OFF_HOP_LIMIT].copy_from_slice(&self.serial.to_le_bytes());
        out[BEACON_OFF_HOP_LIMIT] = self.hop_limit;
        out[BEACON_OFF_ADDR_FAMILY] = self.addr_family;
        out[BEACON_OFF_PORT..BEACON_OFF_NET_ADDR].copy_from_slice(&self.port.to_le_bytes());
        out[BEACON_OFF_NET_ADDR..BEACON_OFF_FRAME_BYTES].copy_from_slice(&self.net_addr);
        let frame_bytes = u32::try_from(total).map_err(|_| WireError::Length)?;
        out[BEACON_OFF_FRAME_BYTES..BEACON_OFF_RESERVED]
            .copy_from_slice(&frame_bytes.to_le_bytes());
        out[BEACON_OFF_RESERVED..BEACON_OFF_REQ_GROUPS].copy_from_slice(&self.reserved);
        out[BEACON_OFF_REQ_GROUPS..].copy_from_slice(&set);
        Ok(out)
    }

    /// Encode the complete canonical wire frame (signed body plus signature).
    pub fn encode_wire(&self) -> Result<Vec<u8>, WireError> {
        let tbs = self.encode_tbs()?;
        let mut out = Vec::new();
        out.try_reserve_exact(tbs.len() + BEACON_SIG_LEN)
            .map_err(|_| WireError::Allocation)?;
        out.extend_from_slice(&tbs);
        out.extend_from_slice(&self.signature);
        Ok(out)
    }

    fn decode_parts(bytes: &[u8], tbs_len: usize) -> Result<Self, WireError> {
        if !(BEACON_FIXED_LEN + BEACON_MIN_SET_LEN..=BEACON_MAX_TBS_LEN).contains(&tbs_len) {
            return Err(WireError::Length);
        }
        let header = &bytes[..BEACON_FIXED_LEN];
        if header[BEACON_OFF_MAGIC..BEACON_OFF_EPOCH] != BEACON_MAGIC {
            return Err(WireError::Magic);
        }
        let frame_bytes =
            u32::from_le_bytes(header[BEACON_OFF_FRAME_BYTES..BEACON_OFF_RESERVED].try_into().unwrap());
        let expected = tbs_len.checked_add(BEACON_SIG_LEN).ok_or(WireError::Length)?;
        if frame_bytes as usize != expected
            || !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&expected)
        {
            return Err(WireError::Length);
        }
        if header[BEACON_OFF_RESERVED..BEACON_OFF_REQ_GROUPS] != [0; 6] {
            return Err(WireError::Reserved);
        }
        let addr_family = header[BEACON_OFF_ADDR_FAMILY];
        if !matches!(addr_family, 4 | 6 | 9) {
            return Err(WireError::Family);
        }
        let res_class: [u8; 16] =
            header[BEACON_OFF_RES_CLASS..BEACON_OFF_RES_INSTANCE].try_into().unwrap();
        let res_instance: [u8; 16] =
            header[BEACON_OFF_RES_INSTANCE..BEACON_OFF_ISSUER_ID].try_into().unwrap();
        valid_text(&res_class)?;
        valid_text(&res_instance)?;
        let node_id: [u8; 16] =
            header[BEACON_OFF_NODE_ID..BEACON_OFF_DOMAIN].try_into().unwrap();
        let domain_hash: [u8; 16] =
            header[BEACON_OFF_DOMAIN..BEACON_OFF_RES_CLASS].try_into().unwrap();
        let issuer_id: [u8; 16] =
            header[BEACON_OFF_ISSUER_ID..BEACON_OFF_SERIAL].try_into().unwrap();
        let serial =
            u64::from_le_bytes(header[BEACON_OFF_SERIAL..BEACON_OFF_HOP_LIMIT].try_into().unwrap());
        if node_id == [0; 16] || domain_hash == [0; 16] || issuer_id == [0; 16] || serial == 0 {
            return Err(WireError::ZeroField);
        }
        let set = &bytes[BEACON_OFF_REQ_GROUPS..tbs_len];
        if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&set.len()) {
            return Err(WireError::Set);
        }
        let req_groups = IdSet64::decode_exact(set, BEACON_SET_LIMITS).map_err(|_| WireError::Set)?;
        Ok(Self {
            magic: BEACON_MAGIC,
            epoch: u16::from_le_bytes(
                header[BEACON_OFF_EPOCH..BEACON_OFF_NONCE].try_into().unwrap(),
            ),
            nonce: u64::from_le_bytes(
                header[BEACON_OFF_NONCE..BEACON_OFF_NODE_ID].try_into().unwrap(),
            ),
            node_id,
            domain_hash,
            res_class,
            res_instance,
            issuer_id,
            serial,
            hop_limit: header[BEACON_OFF_HOP_LIMIT],
            addr_family,
            port: u16::from_le_bytes(
                header[BEACON_OFF_PORT..BEACON_OFF_NET_ADDR].try_into().unwrap(),
            ),
            net_addr: header[BEACON_OFF_NET_ADDR..BEACON_OFF_FRAME_BYTES].try_into().unwrap(),
            frame_bytes,
            reserved: [0; 6],
            req_groups,
            signature: [0; 64],
        })
    }

    /// Decode one canonical signed body (header plus `req_groups`, no signature).
    pub fn decode_tbs(bytes: &[u8]) -> Result<Self, WireError> {
        if !(BEACON_FIXED_LEN + BEACON_MIN_SET_LEN..=BEACON_MAX_TBS_LEN).contains(&bytes.len()) {
            return Err(WireError::Length);
        }
        Self::decode_parts(bytes, bytes.len())
    }

    /// Decode one complete canonical wire frame (structure only; verify separately).
    pub fn decode_wire(bytes: &[u8]) -> Result<Self, WireError> {
        if !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&bytes.len()) {
            return Err(WireError::Length);
        }
        let tbs_len = bytes.len() - BEACON_SIG_LEN;
        let mut out = Self::decode_parts(bytes, tbs_len)?;
        out.signature.copy_from_slice(&bytes[tbs_len..]);
        Ok(out)
    }

    /// Sign the canonical TBS with `BEACON_SIGN_LABEL`, updating `frame_bytes`
    /// and `signature`.
    pub fn sign(&mut self, seed: &[u8; 32]) -> Result<[u8; 64], WireError> {
        let tbs = self.encode_tbs()?;
        let signature = DalekEd25519
            .try_sign(seed, BEACON_SIGN_LABEL, &tbs)
            .ok_or(WireError::Signing)?;
        self.frame_bytes = u32::try_from(tbs.len() + BEACON_SIG_LEN)
            .map_err(|_| WireError::Signing)?;
        self.signature = signature;
        Ok(signature)
    }

    /// Strictly verify `signature` over the canonical TBS under `pubkey`.
    pub fn verify(&self, pubkey: &[u8; 32]) -> bool {
        let Ok(tbs) = self.encode_tbs() else {
            return false;
        };
        DalekEd25519.verify_strict_checked(pubkey, BEACON_SIGN_LABEL, &tbs, &self.signature)
    }

    /// Resource class text with NUL padding removed.
    pub fn class_text(&self) -> Result<&str, WireError> {
        valid_text(&self.res_class)
    }

    /// Resource instance text with NUL padding removed.
    pub fn instance_text(&self) -> Result<&str, WireError> {
        valid_text(&self.res_instance)
    }

    /// Discovery pre-filter: empty requirement passes; otherwise every required
    /// full-width GID must be present in `granted`. Passing is not authorization.
    pub fn admits(&self, granted: &IdSet64) -> bool {
        groups_admit(&self.req_groups, granted)
    }
}

/// Full-width discovery admission pre-filter. Passing is not authorization.
pub fn groups_admit(required: &IdSet64, granted: &IdSet64) -> bool {
    required.is_empty() || required.iter().all(|id| granted.contains(id))
}

/// Enrollment proof of possession over the candidate beacon key (148-byte TBS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeaconKeyPop {
    pub domain: [u8; 16],
    pub node_id: [u8; 16],
    pub static_x25519_pub: [u8; 32],
    pub beacon_ed25519_pub: [u8; 32],
    pub issuer_id: [u8; 16],
    pub issuer_kid: u16,
    pub challenge_nonce: [u8; 32],
}

impl BeaconKeyPop {
    fn validate(&self) -> Result<(), WireError> {
        if self.domain == [0; 16]
            || self.node_id == [0; 16]
            || self.static_x25519_pub == [0; 32]
            || self.issuer_id == [0; 16]
            || self.issuer_kid == 0
        {
            return Err(WireError::ZeroField);
        }
        if !valid_ed25519_public(&self.beacon_ed25519_pub) {
            return Err(WireError::ZeroField);
        }
        if crate::mac::node_id_from_pubkey(&self.static_x25519_pub) != self.node_id {
            return Err(WireError::InvalidField);
        }
        Ok(())
    }

    /// Encode the exact 148-byte signed message with reserved bytes zero.
    pub fn encode_tbs(&self) -> Result<[u8; BEACON_POP_TBS_LEN], WireError> {
        self.validate()?;
        let mut out = [0u8; BEACON_POP_TBS_LEN];
        out[BEACON_POP_OFF_DOMAIN..BEACON_POP_OFF_NODE_ID].copy_from_slice(&self.domain);
        out[BEACON_POP_OFF_NODE_ID..BEACON_POP_OFF_X25519_PUB].copy_from_slice(&self.node_id);
        out[BEACON_POP_OFF_X25519_PUB..BEACON_POP_OFF_ED25519_PUB]
            .copy_from_slice(&self.static_x25519_pub);
        out[BEACON_POP_OFF_ED25519_PUB..BEACON_POP_OFF_ISSUER_ID]
            .copy_from_slice(&self.beacon_ed25519_pub);
        out[BEACON_POP_OFF_ISSUER_ID..BEACON_POP_OFF_ISSUER_KID]
            .copy_from_slice(&self.issuer_id);
        out[BEACON_POP_OFF_ISSUER_KID..BEACON_POP_OFF_RESERVED]
            .copy_from_slice(&self.issuer_kid.to_le_bytes());
        out[BEACON_POP_OFF_CHALLENGE..].copy_from_slice(&self.challenge_nonce);
        Ok(out)
    }

    /// Decode one 148-byte signed message, rejecting non-zero reserved bytes.
    pub fn decode_tbs(bytes: &[u8]) -> Result<Self, WireError> {
        let bytes: &[u8; BEACON_POP_TBS_LEN] =
            bytes.try_into().map_err(|_| WireError::Length)?;
        if bytes[BEACON_POP_OFF_RESERVED..BEACON_POP_OFF_CHALLENGE] != [0; 2] {
            return Err(WireError::Reserved);
        }
        let pop = Self {
            domain: bytes[BEACON_POP_OFF_DOMAIN..BEACON_POP_OFF_NODE_ID].try_into().unwrap(),
            node_id: bytes[BEACON_POP_OFF_NODE_ID..BEACON_POP_OFF_X25519_PUB]
                .try_into()
                .unwrap(),
            static_x25519_pub: bytes[BEACON_POP_OFF_X25519_PUB..BEACON_POP_OFF_ED25519_PUB]
                .try_into()
                .unwrap(),
            beacon_ed25519_pub: bytes[BEACON_POP_OFF_ED25519_PUB..BEACON_POP_OFF_ISSUER_ID]
                .try_into()
                .unwrap(),
            issuer_id: bytes[BEACON_POP_OFF_ISSUER_ID..BEACON_POP_OFF_ISSUER_KID]
                .try_into()
                .unwrap(),
            issuer_kid: u16::from_le_bytes(
                bytes[BEACON_POP_OFF_ISSUER_KID..BEACON_POP_OFF_RESERVED]
                    .try_into()
                    .unwrap(),
            ),
            challenge_nonce: bytes[BEACON_POP_OFF_CHALLENGE..].try_into().unwrap(),
        };
        pop.validate()?;
        Ok(pop)
    }

    /// Sign this PoP message with the candidate beacon seed under
    /// `BEACON_KEY_POP_LABEL`.
    pub fn sign(&self, seed: &[u8; 32]) -> Result<[u8; 64], WireError> {
        let tbs = self.encode_tbs()?;
        DalekEd25519
            .try_sign(seed, BEACON_KEY_POP_LABEL, &tbs)
            .ok_or(WireError::Signing)
    }

    /// Strictly verify `signature` under the embedded candidate beacon key.
    /// The helper is stateless; the issuer must enforce single-use challenges
    /// and verify domain/issuer identity per enrollment session.
    pub fn verify(&self, signature: &[u8; 64]) -> bool {
        let Ok(tbs) = self.encode_tbs() else {
            return false;
        };
        DalekEd25519.verify_strict_checked(
            &self.beacon_ed25519_pub,
            BEACON_KEY_POP_LABEL,
            &tbs,
            signature,
        )
    }
}
