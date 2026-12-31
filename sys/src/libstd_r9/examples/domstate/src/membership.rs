use crypto::identity::RootPin;
use crypto::key::{DalekEd25519, Ed25519Signer};

use crate::codec::{blake3_label, nonzero_id, read_u16, read_u64};
use crate::{Error, Hash, Id, Result};

pub const MEMBERSHIP_LEN: usize = 276;
pub const MEMBERSHIP_TBS_LEN: usize = 180;
pub const VOTERS: usize = 3;
pub const QUORUM: usize = 2;
pub const ENDPOINT_LEN: usize = 20;
pub const MEMBERSHIP_MAGIC: &[u8; 8] = b"R9DSMBR\0";
pub const CONFIG_DOMAIN: &[u8] = b"r9 domstate config\0";
pub const SIGNATURE_DOMAIN: &[u8] = b"r9 domstate membership\0";
pub const SIGNED_INPUT_MAX: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub addr_family: u8,
    pub port: u16,
    pub net_addr: [u8; 16],
}

impl Endpoint {
    pub fn encode(&self) -> [u8; ENDPOINT_LEN] {
        let mut out = [0u8; ENDPOINT_LEN];
        out[0] = self.addr_family;
        out[2..4].copy_from_slice(&self.port.to_le_bytes());
        out[4..20].copy_from_slice(&self.net_addr);
        out
    }

    pub fn decode(raw: &[u8], index: usize) -> Result<Self> {
        if raw.len() != ENDPOINT_LEN {
            return Err(Error::new("R9DSMBR: bad endpoint length"));
        }
        let addr_family = raw[0];
        if addr_family != 4 && addr_family != 6 {
            return Err(Error::new("R9DSMBR: endpoint bad addr_family"));
        }
        if raw[1] != 0 {
            return Err(Error::new("R9DSMBR: endpoint reserved byte nonzero"));
        }
        let port = read_u16(raw, 2);
        if port == 0 {
            return Err(Error::new("R9DSMBR: endpoint port must be nonzero"));
        }
        let net_addr: [u8; 16] = raw[4..20].try_into().expect("endpoint slice");
        if addr_family == 4 {
            if net_addr[0..10] != [0u8; 10] || net_addr[10..12] != [0xff, 0xff] {
                return Err(Error::new("R9DSMBR: endpoint not IPv4-mapped IPv6"));
            }
            if net_addr[12..16] == [0u8; 4] {
                return Err(Error::new("R9DSMBR: endpoint address zero"));
            }
        } else if net_addr == [0u8; 16] {
            return Err(Error::new("R9DSMBR: endpoint address zero"));
        }
        let _ = index;
        Ok(Self { addr_family, port, net_addr })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub signer_kid: u16,
    pub membership_seq: u64,
    pub domain: Id,
    pub cluster_id: Id,
    pub issuer_id: Id,
    pub voters: [Id; VOTERS],
    pub endpoints: [Endpoint; VOTERS],
    pub config_digest: Hash,
    pub signature: [u8; 64],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticConfig {
    pub membership_seq: u64,
    pub domain: Id,
    pub cluster_id: Id,
    pub issuer_id: Id,
    pub voters: [Id; VOTERS],
    pub endpoints: [Endpoint; VOTERS],
    pub config_digest: Hash,
}

impl StaticConfig {
    pub fn quorum(&self) -> usize {
        QUORUM
    }
    pub fn contains(&self, id: &Id) -> bool {
        self.voters.iter().any(|voter| voter == id)
    }
    pub fn voter_index(&self, id: &Id) -> Option<usize> {
        self.voters.iter().position(|voter| voter == id)
    }
    pub fn verify_membership(&self, membership: &Membership, pin: &RootPin) -> Result<()> {
        let verified = membership.verify(pin)?;
        if verified != *self {
            return Err(Error::new("R9DSMBR: static membership mismatch"));
        }
        Ok(())
    }
}

impl Membership {
    pub fn canonical_tbs(&self) -> [u8; MEMBERSHIP_TBS_LEN] {
        let mut out = [0u8; MEMBERSHIP_TBS_LEN];
        out[0..8].copy_from_slice(MEMBERSHIP_MAGIC);
        out[8..10].copy_from_slice(&self.signer_kid.to_le_bytes());
        out[12..20].copy_from_slice(&self.membership_seq.to_le_bytes());
        out[20..36].copy_from_slice(&self.domain);
        out[36..52].copy_from_slice(&self.cluster_id);
        out[52..68].copy_from_slice(&self.issuer_id);
        out[68..70].copy_from_slice(&(VOTERS as u16).to_le_bytes());
        for (i, voter) in self.voters.iter().enumerate() {
            out[72 + i * 16..88 + i * 16].copy_from_slice(voter);
        }
        for (i, endpoint) in self.endpoints.iter().enumerate() {
            let off = 120 + i * ENDPOINT_LEN;
            out[off..off + ENDPOINT_LEN].copy_from_slice(&endpoint.encode());
        }
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let tbs = self.canonical_tbs();
        let digest = blake3_label(CONFIG_DOMAIN, &tbs);
        let mut out = Vec::with_capacity(MEMBERSHIP_LEN);
        out.extend_from_slice(&tbs);
        out.extend_from_slice(&digest);
        out.extend_from_slice(&self.signature);
        debug_assert_eq!(out.len(), MEMBERSHIP_LEN);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() != MEMBERSHIP_LEN {
            return Err(Error::new("R9DSMBR: expected 276 bytes"));
        }
        if &raw[0..8] != MEMBERSHIP_MAGIC {
            return Err(Error::new("R9DSMBR: bad magic"));
        }
        let signer_kid = read_u16(raw, 8);
        if signer_kid == 0 {
            return Err(Error::new("R9DSMBR: signer_kid must be nonzero"));
        }
        if raw[10..12] != [0, 0] {
            return Err(Error::new("R9DSMBR: reserved[2] nonzero"));
        }
        let membership_seq = read_u64(raw, 12);
        if membership_seq == 0 {
            return Err(Error::new("R9DSMBR: membership_seq must be nonzero"));
        }
        let domain: Id = raw[20..36].try_into().expect("domain slice");
        let cluster_id: Id = raw[36..52].try_into().expect("cluster slice");
        let issuer_id: Id = raw[52..68].try_into().expect("issuer slice");
        for (name, value) in [("domain", &domain), ("cluster_id", &cluster_id), ("issuer_id", &issuer_id)] {
            if !nonzero_id(value) {
                return Err(Error::new(match name {
                    "domain" => "R9DSMBR: domain must be nonzero",
                    "cluster_id" => "R9DSMBR: cluster_id must be nonzero",
                    _ => "R9DSMBR: issuer_id must be nonzero",
                }));
            }
        }
        let voter_count = read_u16(raw, 68);
        if voter_count != VOTERS as u16 {
            return Err(Error::new("R9DSMBR: voter_count must be 3"));
        }
        if raw[70..72] != [0, 0] {
            return Err(Error::new("R9DSMBR: reserved2[2] nonzero"));
        }
        let mut voters = [[0u8; 16]; VOTERS];
        for (i, voter) in voters.iter_mut().enumerate() {
            let slice: Id = raw[72 + i * 16..88 + i * 16].try_into().expect("voter slice");
            if !nonzero_id(&slice) {
                return Err(Error::new(match i {
                    0 => "R9DSMBR: voter[0] must be nonzero",
                    1 => "R9DSMBR: voter[1] must be nonzero",
                    _ => "R9DSMBR: voter[2] must be nonzero",
                }));
            }
            *voter = slice;
        }
        if !(voters[0] < voters[1] && voters[1] < voters[2]) {
            return Err(Error::new("R9DSMBR: voters must be sorted and unique"));
        }
        let mut endpoints = [Endpoint {
            addr_family: 0,
            port: 0,
            net_addr: [0u8; 16],
        }; VOTERS];
        for (i, endpoint) in endpoints.iter_mut().enumerate() {
            let off = 120 + i * ENDPOINT_LEN;
            *endpoint = Endpoint::decode(&raw[off..off + ENDPOINT_LEN], i)?;
        }
        let tbs = &raw[0..MEMBERSHIP_TBS_LEN];
        let config_digest = blake3_label(CONFIG_DOMAIN, tbs);
        if raw[180..212] != config_digest {
            return Err(Error::new("R9DSMBR: config_digest mismatch"));
        }
        let signature: [u8; 64] = raw[212..276].try_into().expect("signature slice");
        if signature == [0u8; 64] {
            return Err(Error::new("R9DSMBR: signature must be nonzero"));
        }
        Ok(Self {
            signer_kid,
            membership_seq,
            domain,
            cluster_id,
            issuer_id,
            voters,
            endpoints,
            config_digest,
            signature,
        })
    }

    pub fn verify(&self, pin: &RootPin) -> Result<StaticConfig> {
        if pin.domain.0 != self.domain {
            return Err(Error::new("R9DSMBR: domain pin mismatch"));
        }
        if pin.key.issuer_id.as_bytes() != &self.issuer_id {
            return Err(Error::new("R9DSMBR: issuer pin mismatch"));
        }
        if pin.key.kid.get() != self.signer_kid {
            return Err(Error::new("R9DSMBR: signer_kid pin mismatch"));
        }
        let tbs = self.canonical_tbs();
        let signed_len = SIGNATURE_DOMAIN.len() + tbs.len();
        if signed_len > SIGNED_INPUT_MAX {
            return Err(Error::new("R9DSMBR: signed input exceeds 4096-byte bound"));
        }
        let digest = blake3_label(CONFIG_DOMAIN, &tbs);
        if digest != self.config_digest {
            return Err(Error::new("R9DSMBR: config_digest mismatch"));
        }
        if !DalekEd25519.verify_strict_checked(
            &pin.key.ed25519_pub,
            SIGNATURE_DOMAIN,
            &tbs,
            &self.signature,
        ) {
            return Err(Error::new("R9DSMBR: signature verification failed"));
        }
        Ok(StaticConfig {
            membership_seq: self.membership_seq,
            domain: self.domain,
            cluster_id: self.cluster_id,
            issuer_id: self.issuer_id,
            voters: self.voters,
            endpoints: self.endpoints,
            config_digest: self.config_digest,
        })
    }

    pub fn decode_verified(raw: &[u8], pin: &RootPin) -> Result<(Self, StaticConfig)> {
        let membership = Self::decode(raw)?;
        let config = membership.verify(pin)?;
        Ok((membership, config))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_signed(
        signer_kid: u16,
        membership_seq: u64,
        domain: Id,
        cluster_id: Id,
        issuer_id: Id,
        voters: [Id; VOTERS],
        endpoints: [Endpoint; VOTERS],
        pin: &RootPin,
        seed: &[u8; 32],
    ) -> Result<Self> {
        if signer_kid == 0 || signer_kid != pin.key.kid.get() {
            return Err(Error::new("R9DSMBR: signer_kid pin mismatch"));
        }
        if domain != pin.domain.0 || issuer_id != *pin.key.issuer_id.as_bytes() {
            return Err(Error::new("R9DSMBR: membership pin mismatch"));
        }
        if membership_seq == 0 {
            return Err(Error::new("R9DSMBR: membership_seq must be nonzero"));
        }
        if !nonzero_id(&cluster_id) || !nonzero_id(&domain) || !nonzero_id(&issuer_id) {
            return Err(Error::new("R9DSMBR: zero id"));
        }
        for voter in &voters {
            if !nonzero_id(voter) {
                return Err(Error::new("R9DSMBR: zero voter"));
            }
        }
        if !(voters[0] < voters[1] && voters[1] < voters[2]) {
            return Err(Error::new("R9DSMBR: voters must be sorted and unique"));
        }
        for (i, ep) in endpoints.iter().enumerate() {
            let _ = Endpoint::decode(&ep.encode(), i)?;
        }
        if DalekEd25519.pubkey_from_seed(seed) != pin.key.ed25519_pub {
            return Err(Error::new("R9DSMBR: seed does not match pin"));
        }
        let mut tbs = [0u8; MEMBERSHIP_TBS_LEN];
        tbs[0..8].copy_from_slice(MEMBERSHIP_MAGIC);
        tbs[8..10].copy_from_slice(&signer_kid.to_le_bytes());
        tbs[12..20].copy_from_slice(&membership_seq.to_le_bytes());
        tbs[20..36].copy_from_slice(&domain);
        tbs[36..52].copy_from_slice(&cluster_id);
        tbs[52..68].copy_from_slice(&issuer_id);
        tbs[68..70].copy_from_slice(&(VOTERS as u16).to_le_bytes());
        for (i, voter) in voters.iter().enumerate() {
            tbs[72 + i * 16..88 + i * 16].copy_from_slice(voter);
        }
        for (i, ep) in endpoints.iter().enumerate() {
            let off = 120 + i * ENDPOINT_LEN;
            tbs[off..off + ENDPOINT_LEN].copy_from_slice(&ep.encode());
        }
        let config_digest = blake3_label(CONFIG_DOMAIN, &tbs);
        let signature = DalekEd25519.sign(seed, SIGNATURE_DOMAIN, &tbs);
        Ok(Self {
            signer_kid,
            membership_seq,
            domain,
            cluster_id,
            issuer_id,
            voters,
            endpoints,
            config_digest,
            signature,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedBootstrapPermit {
    membership: Membership,
    config: StaticConfig,
}

impl SignedBootstrapPermit {
    pub fn from_bytes(raw: &[u8], pin: &RootPin) -> Result<Self> {
        let (membership, config) = Membership::decode_verified(raw, pin)?;
        Ok(Self { membership, config })
    }

    pub fn from_membership(membership: Membership, pin: &RootPin) -> Result<Self> {
        let config = membership.verify(pin)?;
        Ok(Self { membership, config })
    }

    pub fn membership(&self) -> &Membership {
        &self.membership
    }

    pub fn config(&self) -> &StaticConfig {
        &self.config
    }

    pub fn verify(&self, pin: &RootPin) -> Result<()> {
        let config = self.membership.verify(pin)?;
        if config != self.config {
            return Err(Error::new("R9DSMBR: bootstrap permit mismatch"));
        }
        Ok(())
    }
}

