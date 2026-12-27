#![forbid(unsafe_code)]

//! Strict R9CS0001 / R9MS v1 / R9CF0001 codecs, strict whole-record
//! pagination, and four-class inspector reconstruction (M1.4/M3.5).

use std::fmt;
use std::ops::Range;

use ds::gcra::{
    ClassFeedbackScales, FourClassInspectorMultipliers, R9msReconstructionInputs,
    compute_feedback_scales_with, reconstruct_r9ms_v1,
};
use ds::rate_ring::RateRingSnapshot;

pub use ds::gcra::{ReconstructionProvenance, coherent_scales_match, encode_anon_q8};

pub const R9CS_MAGIC: &[u8; 8] = b"R9CS0001";
pub const R9CS_RECORD_BYTES: usize = 64;
pub const R9MS_MAGIC: &[u8; 4] = b"R9MS";
pub const R9MS_RECORD_BYTES: usize = 96;
pub const R9CF_MAGIC: &[u8; 8] = b"R9CF0001";
pub const R9CF_RECORD_BYTES: usize = 144;
pub const MAX_RECORD_BYTES: usize = R9CF_RECORD_BYTES;
pub const MAX_RECORDS_PER_READ: usize = 512;
pub const MAX_RESPONSE_BYTES: usize = MAX_RECORDS_PER_READ * R9CF_RECORD_BYTES;
pub const MAX_R9MS_RESPONSE_BYTES: usize = MAX_RECORDS_PER_READ * R9MS_RECORD_BYTES;
pub const MAX_R9CF_RESPONSE_BYTES: usize = MAX_RECORDS_PER_READ * R9CF_RECORD_BYTES;
pub const MAX_SNAPSHOT_ROWS: usize = 4096;
pub const MAX_WINDOW_MS: u32 = 960;
pub const ANON_OWNER_UID: u32 = 0xFFFF_FFFF;
pub const FEDERATED_OWNER_UID_BIT: u32 = 0x8000_0000;
pub const SYSTEM_OWNER_TIER: u8 = 0xFF;
pub const Q8_SEMANTIC_MIN: u8 = 13;
pub const Q8_SEMANTIC_MAX: u8 = 255;
pub const FEEDBACK_VERSION: u16 = 1;
pub const FEEDBACK_ALGORITHM_VERSION: u16 = 1;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct ConnFlags(pub u32);

impl ConnFlags {
    pub const CONTROL_ACTIVE: Self = Self(0x01);
    pub const METADATA_ACTIVE: Self = Self(0x02);
    pub const BULK_ACTIVE: Self = Self(0x04);
    pub const SOFT_MOUNT: Self = Self(0x08);
    pub const DEGRADED: Self = Self(0x10);
    pub const REKEYING: Self = Self(0x20);
    pub const RELAY_HOP: Self = Self(0x40);
    pub const RBAC_SHAPING: Self = Self(0x80);
    pub const KNOWN_BITS: u32 = 0xFF;

    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::KNOWN_BITS != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Name-based overlap conversion: connection activity bits are dropped.
    pub const fn to_edge_overlap(self) -> EdgeFlags {
        let mut bits = 0u16;
        if (self.0 & Self::SOFT_MOUNT.0) != 0 {
            bits |= EdgeFlags::SOFT_MOUNT.0;
        }
        if (self.0 & Self::DEGRADED.0) != 0 {
            bits |= EdgeFlags::DEGRADED.0;
        }
        if (self.0 & Self::REKEYING.0) != 0 {
            bits |= EdgeFlags::REKEYING.0;
        }
        if (self.0 & Self::RELAY_HOP.0) != 0 {
            bits |= EdgeFlags::RELAY_HOP.0;
        }
        if (self.0 & Self::RBAC_SHAPING.0) != 0 {
            bits |= EdgeFlags::RBAC_SHAPING.0;
        }
        EdgeFlags(bits)
    }
}

impl std::ops::BitOr for ConnFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for ConnFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct EdgeFlags(pub u16);

impl EdgeFlags {
    pub const SOFT_MOUNT: Self = Self(0x0001);
    pub const DEGRADED: Self = Self(0x0002);
    pub const REKEYING: Self = Self(0x0004);
    pub const RELAY_HOP: Self = Self(0x0008);
    pub const RBAC_SHAPING: Self = Self(0x0010);
    pub const KNOWN_BITS: u16 = 0x001F;

    pub const fn from_bits(bits: u16) -> Option<Self> {
        if bits & !Self::KNOWN_BITS != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn to_conn_overlap(self) -> ConnFlags {
        let mut bits = 0u32;
        if (self.0 & Self::SOFT_MOUNT.0) != 0 {
            bits |= ConnFlags::SOFT_MOUNT.0;
        }
        if (self.0 & Self::DEGRADED.0) != 0 {
            bits |= ConnFlags::DEGRADED.0;
        }
        if (self.0 & Self::REKEYING.0) != 0 {
            bits |= ConnFlags::REKEYING.0;
        }
        if (self.0 & Self::RELAY_HOP.0) != 0 {
            bits |= ConnFlags::RELAY_HOP.0;
        }
        if (self.0 & Self::RBAC_SHAPING.0) != 0 {
            bits |= ConnFlags::RBAC_SHAPING.0;
        }
        ConnFlags(bits)
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct CoherentFlags(pub u16);

impl CoherentFlags {
    pub const HEAVY_CONGESTION: Self = Self(0x01);
    pub const SHAPING_ACTIVE: Self = Self(0x02);
    pub const KNOWN_BITS: u16 = 0x03;

    pub const fn from_bits(bits: u16) -> Option<Self> {
        if bits & !Self::KNOWN_BITS != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl std::ops::BitOr for EdgeFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for EdgeFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitOr for CoherentFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for CoherentFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum OwnerKind {
    #[default]
    Anonymous,
    DomainMember { uid: u32 },
    Federated { uid: u32 },
    SystemPool,
}

impl OwnerKind {
    pub const fn to_wire(self) -> (u32, u8) {
        match self {
            Self::Anonymous => (ANON_OWNER_UID, 0),
            Self::Federated { uid } => (uid, 1),
            Self::DomainMember { uid } => (uid, 2),
            Self::SystemPool => (0, SYSTEM_OWNER_TIER),
        }
    }

    pub fn from_wire(owner_uid: u32, auth_tier: u8) -> Result<Self, WireError> {
        match auth_tier {
            0 => {
                if owner_uid == ANON_OWNER_UID {
                    Ok(Self::Anonymous)
                } else {
                    Err(WireError::InvalidOwner)
                }
            }
            1 => {
                if owner_uid >= FEDERATED_OWNER_UID_BIT && owner_uid != ANON_OWNER_UID {
                    Ok(Self::Federated { uid: owner_uid })
                } else {
                    Err(WireError::InvalidOwner)
                }
            }
            2 => {
                if owner_uid < FEDERATED_OWNER_UID_BIT {
                    Ok(Self::DomainMember { uid: owner_uid })
                } else {
                    Err(WireError::InvalidOwner)
                }
            }
            SYSTEM_OWNER_TIER => {
                if owner_uid == 0 {
                    Ok(Self::SystemPool)
                } else {
                    Err(WireError::InvalidOwner)
                }
            }
            _ => Err(WireError::InvalidOwner),
        }
    }

    pub fn validate_wire(self) -> Result<(), WireError> {
        let (uid, tier) = self.to_wire();
        match Self::from_wire(uid, tier) {
            Ok(_) => Ok(()),
            Err(err) => Err(err),
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WireError {
    Truncated,
    TrailingBytes,
    BadMagic,
    NonZeroReservedPad,
    InvalidWindow,
    ReservedFlags,
    ReservedLanes,
    InvalidOwner,
    NonZeroReserved,
    UnsupportedVersion,
    UnsupportedAlgorithm,
    InvalidQ8,
    InvalidScale,
    PolicySeqOverflow,
    InvalidOffset,
    ShortBuffer,
    StaleSnapshot,
    ResponseTooLarge,
    TooManyRecords,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for WireError {}

fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

fn check_record_len(bytes: &[u8], expected: usize) -> Result<(), WireError> {
    if bytes.len() < expected {
        return Err(WireError::Truncated);
    }
    if bytes.len() > expected {
        return Err(WireError::TrailingBytes);
    }
    Ok(())
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ConnStatWire {
    pub window_ms: u32,
    pub flags: ConnFlags,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
}

pub fn encode_r9cs(row: &ConnStatWire) -> Result<Vec<u8>, WireError> {
    if row.window_ms > MAX_WINDOW_MS {
        return Err(WireError::InvalidWindow);
    }
    if row.flags.bits() & !ConnFlags::KNOWN_BITS != 0 {
        return Err(WireError::ReservedFlags);
    }
    let mut out = Vec::with_capacity(R9CS_RECORD_BYTES);
    out.extend_from_slice(R9CS_MAGIC);
    out.extend_from_slice(&row.window_ms.to_le_bytes());
    out.extend_from_slice(&row.flags.bits().to_le_bytes());
    out.extend_from_slice(&row.rx_bps.to_le_bytes());
    out.extend_from_slice(&row.tx_bps.to_le_bytes());
    out.extend_from_slice(&row.total_rx_bytes.to_le_bytes());
    out.extend_from_slice(&row.total_tx_bytes.to_le_bytes());
    out.extend_from_slice(&row.srtt_us.to_le_bytes());
    out.extend_from_slice(&row.rttvar_us.to_le_bytes());
    out.extend_from_slice(&row.min_rtt_us.to_le_bytes());
    out.extend_from_slice(&row.inflight_bytes.to_le_bytes());
    Ok(out)
}

pub fn decode_r9cs(bytes: &[u8]) -> Result<ConnStatWire, WireError> {
    check_record_len(bytes, R9CS_RECORD_BYTES)?;
    if &bytes[0..8] != R9CS_MAGIC {
        return Err(WireError::BadMagic);
    }
    let window_ms = le32(&bytes[8..12]);
    if window_ms > MAX_WINDOW_MS {
        return Err(WireError::InvalidWindow);
    }
    let raw_flags = le32(&bytes[12..16]);
    let flags = ConnFlags::from_bits(raw_flags).ok_or(WireError::ReservedFlags)?;
    Ok(ConnStatWire {
        window_ms,
        flags,
        rx_bps: le64(&bytes[16..24]),
        tx_bps: le64(&bytes[24..32]),
        total_rx_bytes: le64(&bytes[32..40]),
        total_tx_bytes: le64(&bytes[40..48]),
        srtt_us: le32(&bytes[48..52]),
        rttvar_us: le32(&bytes[52..56]),
        min_rtt_us: le32(&bytes[56..60]),
        inflight_bytes: le32(&bytes[60..64]),
    })
}

pub fn format_r9cs_text(row: &ConnStatWire) -> String {
    format_r9cs_text_with_drops(row, 0)
}

pub fn format_r9cs_text_with_drops(row: &ConnStatWire, drops: u64) -> String {
    format!(
        "version 1\nwindow_ms {}\nflags 0x{:08x}\nrx_bps {}\ntx_bps {}\ntotal_rx {}\ntotal_tx {}\nsrtt_us {}\nrttvar_us {}\nmin_rtt_us {}\ninflight_bytes {}\ndrops {}\n",
        row.window_ms,
        row.flags.bits(),
        row.rx_bps,
        row.tx_bps,
        row.total_rx_bytes,
        row.total_tx_bytes,
        row.srtt_us,
        row.rttvar_us,
        row.min_rtt_us,
        row.inflight_bytes,
        drops,
    )
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MeshEdgeStatWire {
    pub conv_id: u32,
    pub peer_node_id: [u8; 16],
    pub owner: OwnerKind,
    pub active_lanes: u8,
    pub state_flags: EdgeFlags,
    pub window_ms: u32,
    pub hop_count_est: u16,
    pub feedback_scale_q8: u8,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub drop_count: u32,
    pub policy_seq: u64,
}

pub fn encode_r9ms(row: &MeshEdgeStatWire) -> Result<Vec<u8>, WireError> {
    if row.policy_seq > u32::MAX as u64 {
        return Err(WireError::PolicySeqOverflow);
    }
    if row.active_lanes & !0x07 != 0 {
        return Err(WireError::ReservedLanes);
    }
    if row.state_flags.bits() & !EdgeFlags::KNOWN_BITS != 0 {
        return Err(WireError::ReservedFlags);
    }
    if row.window_ms > MAX_WINDOW_MS {
        return Err(WireError::InvalidWindow);
    }
    row.owner.validate_wire()?;
    let (owner_uid, auth_tier) = row.owner.to_wire();
    let mut out = Vec::with_capacity(R9MS_RECORD_BYTES);
    out.extend_from_slice(R9MS_MAGIC);
    out.extend_from_slice(&row.conv_id.to_le_bytes());
    out.extend_from_slice(&row.peer_node_id);
    out.extend_from_slice(&owner_uid.to_le_bytes());
    out.push(auth_tier);
    out.push(row.active_lanes);
    out.extend_from_slice(&row.state_flags.bits().to_le_bytes());
    out.extend_from_slice(&row.window_ms.to_le_bytes());
    out.extend_from_slice(&row.hop_count_est.to_le_bytes());
    out.push(row.feedback_scale_q8);
    out.push(0);
    out.extend_from_slice(&row.rx_bps.to_le_bytes());
    out.extend_from_slice(&row.tx_bps.to_le_bytes());
    out.extend_from_slice(&row.total_rx_bytes.to_le_bytes());
    out.extend_from_slice(&row.total_tx_bytes.to_le_bytes());
    out.extend_from_slice(&row.srtt_us.to_le_bytes());
    out.extend_from_slice(&row.rttvar_us.to_le_bytes());
    out.extend_from_slice(&row.min_rtt_us.to_le_bytes());
    out.extend_from_slice(&row.inflight_bytes.to_le_bytes());
    out.extend_from_slice(&row.drop_count.to_le_bytes());
    out.extend_from_slice(&(row.policy_seq as u32).to_le_bytes());
    Ok(out)
}

/// Structural R9MS v1 decode. Byte 38 accepts every q8 value; semantic
/// validation rejects future reserved values below 13.
pub fn decode_r9ms(bytes: &[u8]) -> Result<MeshEdgeStatWire, WireError> {
    check_record_len(bytes, R9MS_RECORD_BYTES)?;
    if &bytes[0..4] != R9MS_MAGIC {
        return Err(WireError::BadMagic);
    }
    if bytes[39] != 0 {
        return Err(WireError::NonZeroReservedPad);
    }
    let active_lanes = bytes[29];
    if active_lanes & !0x07 != 0 {
        return Err(WireError::ReservedLanes);
    }
    let state_flags =
        EdgeFlags::from_bits(le16(&bytes[30..32])).ok_or(WireError::ReservedFlags)?;
    let window_ms = le32(&bytes[32..36]);
    if window_ms > MAX_WINDOW_MS {
        return Err(WireError::InvalidWindow);
    }
    let owner = OwnerKind::from_wire(le32(&bytes[24..28]), bytes[28])?;
    let mut peer_node_id = [0u8; 16];
    peer_node_id.copy_from_slice(&bytes[8..24]);
    Ok(MeshEdgeStatWire {
        conv_id: le32(&bytes[4..8]),
        peer_node_id,
        owner,
        active_lanes,
        state_flags,
        window_ms,
        hop_count_est: le16(&bytes[36..38]),
        feedback_scale_q8: bytes[38],
        rx_bps: le64(&bytes[40..48]),
        tx_bps: le64(&bytes[48..56]),
        total_rx_bytes: le64(&bytes[56..64]),
        total_tx_bytes: le64(&bytes[64..72]),
        srtt_us: le32(&bytes[72..76]),
        rttvar_us: le32(&bytes[76..80]),
        min_rtt_us: le32(&bytes[80..84]),
        inflight_bytes: le32(&bytes[84..88]),
        drop_count: le32(&bytes[88..92]),
        policy_seq: u64::from(le32(&bytes[92..96])),
    })
}

pub fn validate_r9ms_v1_semantics(row: &MeshEdgeStatWire) -> Result<(), WireError> {
    if row.feedback_scale_q8 < Q8_SEMANTIC_MIN || row.feedback_scale_q8 > Q8_SEMANTIC_MAX {
        return Err(WireError::InvalidQ8);
    }
    if row.window_ms > MAX_WINDOW_MS {
        return Err(WireError::InvalidWindow);
    }
    if row.policy_seq > u32::MAX as u64 {
        return Err(WireError::PolicySeqOverflow);
    }
    Ok(())
}

pub fn decode_r9ms_semantic(bytes: &[u8]) -> Result<MeshEdgeStatWire, WireError> {
    let row = decode_r9ms(bytes)?;
    validate_r9ms_v1_semantics(&row)?;
    Ok(row)
}

fn hex16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

pub fn format_r9ms_line(row: &MeshEdgeStatWire) -> String {
    let (owner_uid, auth_tier) = row.owner.to_wire();
    let shaping = if row.state_flags.contains(EdgeFlags::RBAC_SHAPING)
        || row.feedback_scale_q8 < 255
    {
        1
    } else {
        0
    };
    format!(
        "{} {} owner_uid={} auth_tier={} lanes=0x{:02x} flags=0x{:04x} window_ms={} hop_count={} rx_bps={} tx_bps={} total_rx={} total_tx={} srtt_us={} rttvar_us={} min_rtt_us={} inflight={} drops={} policy_seq={} scale_q8={} shaping={}",
        row.conv_id,
        hex16(&row.peer_node_id),
        owner_uid,
        auth_tier,
        row.active_lanes,
        row.state_flags.bits(),
        row.window_ms,
        row.hop_count_est,
        row.rx_bps,
        row.tx_bps,
        row.total_rx_bytes,
        row.total_tx_bytes,
        row.srtt_us,
        row.rttvar_us,
        row.min_rtt_us,
        row.inflight_bytes,
        row.drop_count,
        row.policy_seq,
        row.feedback_scale_q8,
        shaping,
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoherentFeedbackRecord {
    pub version: u16,
    pub algorithm_version: u16,
    pub flags: CoherentFlags,
    pub conv_id: u32,
    pub window_ms: u32,
    pub peer_node_id: [u8; 16],
    pub owner: OwnerKind,
    pub active_lanes: u8,
    pub policy_seq: u64,
    pub feedback_tick: u64,
    pub published_generation: u64,
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub prev_drop_count: u32,
    pub window_drop_count: u32,
    pub total_auth_drops: u64,
    pub total_security_rejects: u64,
    pub base_fp10: [u16; 4],
    pub elastic_fp10: [u16; 4],
}

impl Default for CoherentFeedbackRecord {
    fn default() -> Self {
        Self {
            version: FEEDBACK_VERSION,
            algorithm_version: FEEDBACK_ALGORITHM_VERSION,
            flags: CoherentFlags(0),
            conv_id: 0,
            window_ms: 0,
            peer_node_id: [0; 16],
            owner: OwnerKind::Anonymous,
            active_lanes: 0,
            policy_seq: 0,
            feedback_tick: 0,
            published_generation: 0,
            window_start_ms: 0,
            window_end_ms: 0,
            srtt_us: 0,
            rttvar_us: 0,
            min_rtt_us: 0,
            inflight_bytes: 0,
            prev_drop_count: 0,
            window_drop_count: 0,
            total_auth_drops: 0,
            total_security_rejects: 0,
            base_fp10: [1024; 4],
            elastic_fp10: [1024; 4],
        }
    }
}

impl CoherentFeedbackRecord {
    pub fn encode(&self) -> Result<[u8; R9CF_RECORD_BYTES], WireError> {
        if self.version != FEEDBACK_VERSION {
            return Err(WireError::UnsupportedVersion);
        }
        if self.algorithm_version != FEEDBACK_ALGORITHM_VERSION {
            return Err(WireError::UnsupportedAlgorithm);
        }
        if self.flags.bits() & !CoherentFlags::KNOWN_BITS != 0 {
            return Err(WireError::ReservedFlags);
        }
        if self.active_lanes & !0x07 != 0 {
            return Err(WireError::ReservedLanes);
        }
        if self.window_ms > MAX_WINDOW_MS || self.window_end_ms < self.window_start_ms {
            return Err(WireError::InvalidWindow);
        }
        self.owner.validate_wire()?;
        for &scale in self.base_fp10.iter().chain(self.elastic_fp10.iter()) {
            if !(51..=2048).contains(&scale) {
                return Err(WireError::InvalidScale);
            }
        }
        let (owner_uid, auth_tier) = self.owner.to_wire();
        let mut out = [0u8; R9CF_RECORD_BYTES];
        out[0..8].copy_from_slice(R9CF_MAGIC);
        out[8..10].copy_from_slice(&self.version.to_le_bytes());
        out[10..12].copy_from_slice(&self.algorithm_version.to_le_bytes());
        out[12..14].copy_from_slice(&self.flags.bits().to_le_bytes());
        out[16..20].copy_from_slice(&self.conv_id.to_le_bytes());
        out[20..24].copy_from_slice(&self.window_ms.to_le_bytes());
        out[24..40].copy_from_slice(&self.peer_node_id);
        out[40..44].copy_from_slice(&owner_uid.to_le_bytes());
        out[44] = auth_tier;
        out[45] = self.active_lanes;
        out[48..56].copy_from_slice(&self.policy_seq.to_le_bytes());
        out[56..64].copy_from_slice(&self.feedback_tick.to_le_bytes());
        out[64..72].copy_from_slice(&self.published_generation.to_le_bytes());
        out[72..80].copy_from_slice(&self.window_start_ms.to_le_bytes());
        out[80..88].copy_from_slice(&self.window_end_ms.to_le_bytes());
        out[88..92].copy_from_slice(&self.srtt_us.to_le_bytes());
        out[92..96].copy_from_slice(&self.rttvar_us.to_le_bytes());
        out[96..100].copy_from_slice(&self.min_rtt_us.to_le_bytes());
        out[100..104].copy_from_slice(&self.inflight_bytes.to_le_bytes());
        out[104..108].copy_from_slice(&self.prev_drop_count.to_le_bytes());
        out[108..112].copy_from_slice(&self.window_drop_count.to_le_bytes());
        out[112..120].copy_from_slice(&self.total_auth_drops.to_le_bytes());
        out[120..128].copy_from_slice(&self.total_security_rejects.to_le_bytes());
        for (idx, scale) in self.base_fp10.iter().enumerate() {
            let off = 128 + idx * 2;
            out[off..off + 2].copy_from_slice(&scale.to_le_bytes());
        }
        for (idx, scale) in self.elastic_fp10.iter().enumerate() {
            let off = 136 + idx * 2;
            out[off..off + 2].copy_from_slice(&scale.to_le_bytes());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check_record_len(bytes, R9CF_RECORD_BYTES)?;
        if &bytes[0..8] != R9CF_MAGIC {
            return Err(WireError::BadMagic);
        }
        let version = le16(&bytes[8..10]);
        if version != FEEDBACK_VERSION {
            return Err(WireError::UnsupportedVersion);
        }
        let algorithm_version = le16(&bytes[10..12]);
        if algorithm_version != FEEDBACK_ALGORITHM_VERSION {
            return Err(WireError::UnsupportedAlgorithm);
        }
        let flags =
            CoherentFlags::from_bits(le16(&bytes[12..14])).ok_or(WireError::ReservedFlags)?;
        if le16(&bytes[14..16]) != 0 || le16(&bytes[46..48]) != 0 {
            return Err(WireError::NonZeroReserved);
        }
        let window_ms = le32(&bytes[20..24]);
        if window_ms > MAX_WINDOW_MS {
            return Err(WireError::InvalidWindow);
        }
        let window_start_ms = le64(&bytes[72..80]);
        let window_end_ms = le64(&bytes[80..88]);
        if window_end_ms < window_start_ms {
            return Err(WireError::InvalidWindow);
        }
        let active_lanes = bytes[45];
        if active_lanes & !0x07 != 0 {
            return Err(WireError::ReservedLanes);
        }
        let owner = OwnerKind::from_wire(le32(&bytes[40..44]), bytes[44])?;
        let mut peer_node_id = [0u8; 16];
        peer_node_id.copy_from_slice(&bytes[24..40]);
        let mut base_fp10 = [0u16; 4];
        let mut elastic_fp10 = [0u16; 4];
        for idx in 0..4 {
            let base_off = 128 + idx * 2;
            let elastic_off = 136 + idx * 2;
            base_fp10[idx] = le16(&bytes[base_off..base_off + 2]);
            elastic_fp10[idx] = le16(&bytes[elastic_off..elastic_off + 2]);
        }
        for &scale in base_fp10.iter().chain(elastic_fp10.iter()) {
            if !(51..=2048).contains(&scale) {
                return Err(WireError::InvalidScale);
            }
        }
        Ok(Self {
            version,
            algorithm_version,
            flags,
            conv_id: le32(&bytes[16..20]),
            window_ms,
            peer_node_id,
            owner,
            active_lanes,
            policy_seq: le64(&bytes[48..56]),
            feedback_tick: le64(&bytes[56..64]),
            published_generation: le64(&bytes[64..72]),
            window_start_ms,
            window_end_ms,
            srtt_us: le32(&bytes[88..92]),
            rttvar_us: le32(&bytes[92..96]),
            min_rtt_us: le32(&bytes[96..100]),
            inflight_bytes: le32(&bytes[100..104]),
            prev_drop_count: le32(&bytes[104..108]),
            window_drop_count: le32(&bytes[108..112]),
            total_auth_drops: le64(&bytes[112..120]),
            total_security_rejects: le64(&bytes[120..128]),
            base_fp10,
            elastic_fp10,
        })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum RecordFormat {
    R9ms,
    R9cf,
}

impl RecordFormat {
    pub const fn record_len(self) -> usize {
        match self {
            Self::R9ms => R9MS_RECORD_BYTES,
            Self::R9cf => R9CF_RECORD_BYTES,
        }
    }

    pub const fn max_response_bytes(self) -> usize {
        match self {
            Self::R9ms => MAX_R9MS_RESPONSE_BYTES,
            Self::R9cf => MAX_R9CF_RESPONSE_BYTES,
        }
    }
}

/// Whole-record page range. Offset must be record-aligned; a count shorter
/// than one record is `ShortBuffer`, never fake EOF. Requests are clamped to
/// the hard per-read record cap.
pub fn page_record_range(
    format: RecordFormat,
    total_records: usize,
    offset: u64,
    count: u32,
) -> Result<Range<usize>, WireError> {
    let record_len = format.record_len();
    if offset % record_len as u64 != 0 {
        return Err(WireError::InvalidOffset);
    }
    if (count as usize) < record_len {
        return Err(WireError::ShortBuffer);
    }
    let requested =
        ((count as usize) / record_len).min(MAX_RECORDS_PER_READ);
    let start = (offset / record_len as u64) as usize;
    if start >= total_records {
        return Ok(total_records..total_records);
    }
    let end = start.saturating_add(requested).min(total_records);
    Ok(start..end)
}

pub fn decode_r9ms_page(bytes: &[u8]) -> Result<Vec<MeshEdgeStatWire>, WireError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() > MAX_R9MS_RESPONSE_BYTES {
        return Err(WireError::ResponseTooLarge);
    }
    if bytes.len() < R9MS_RECORD_BYTES || bytes.len() % R9MS_RECORD_BYTES != 0 {
        return Err(WireError::ShortBuffer);
    }
    let count = bytes.len() / R9MS_RECORD_BYTES;
    if count > MAX_RECORDS_PER_READ {
        return Err(WireError::TooManyRecords);
    }
    let mut records = Vec::with_capacity(count);
    for chunk in bytes.chunks_exact(R9MS_RECORD_BYTES) {
        let record = decode_r9ms(chunk)?;
        validate_r9ms_v1_semantics(&record)?;
        records.push(record);
    }
    Ok(records)
}

pub fn decode_r9cf_page(bytes: &[u8]) -> Result<Vec<CoherentFeedbackRecord>, WireError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() > MAX_R9CF_RESPONSE_BYTES {
        return Err(WireError::ResponseTooLarge);
    }
    if bytes.len() < R9CF_RECORD_BYTES || bytes.len() % R9CF_RECORD_BYTES != 0 {
        return Err(WireError::ShortBuffer);
    }
    let count = bytes.len() / R9CF_RECORD_BYTES;
    if count > MAX_RECORDS_PER_READ {
        return Err(WireError::TooManyRecords);
    }
    let mut records = Vec::with_capacity(count);
    for chunk in bytes.chunks_exact(R9CF_RECORD_BYTES) {
        records.push(CoherentFeedbackRecord::decode(chunk)?);
    }
    Ok(records)
}

pub fn encode_r9ms_page(records: &[MeshEdgeStatWire]) -> Result<Vec<u8>, WireError> {
    if records.len() > MAX_RECORDS_PER_READ {
        return Err(WireError::TooManyRecords);
    }
    let mut out = Vec::with_capacity(records.len() * R9MS_RECORD_BYTES);
    for record in records {
        out.extend_from_slice(&encode_r9ms(record)?);
    }
    if out.len() > MAX_R9MS_RESPONSE_BYTES {
        return Err(WireError::ResponseTooLarge);
    }
    Ok(out)
}

pub fn encode_r9cf_page(records: &[CoherentFeedbackRecord]) -> Result<Vec<u8>, WireError> {
    if records.len() > MAX_RECORDS_PER_READ {
        return Err(WireError::TooManyRecords);
    }
    let mut out = Vec::with_capacity(records.len() * R9CF_RECORD_BYTES);
    for record in records {
        out.extend_from_slice(&record.encode()?);
    }
    if out.len() > MAX_R9CF_RESPONSE_BYTES {
        return Err(WireError::ResponseTooLarge);
    }
    Ok(out)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SnapshotToken {
    pub policy_generation: u64,
    pub row_generation: u64,
}

impl SnapshotToken {
    pub const fn new(policy_generation: u64, row_generation: u64) -> Self {
        Self { policy_generation, row_generation }
    }
}

/// Record-aligned, generation-checked pagination state machine. Offset 0
/// starts a new snapshot; offset > 0 must carry the same snapshot token or the
/// cursor resets and reports `StaleSnapshot` so the caller restarts at zero.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaginationCursor {
    format: RecordFormat,
    offset: u64,
    token: Option<SnapshotToken>,
    records_collected: usize,
    finished: bool,
}

impl PaginationCursor {
    pub fn new(format: RecordFormat) -> Self {
        Self {
            format,
            offset: 0,
            token: None,
            records_collected: 0,
            finished: false,
        }
    }

    pub fn format(&self) -> RecordFormat {
        self.format
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn token(&self) -> Option<SnapshotToken> {
        self.token
    }

    pub fn records_collected(&self) -> usize {
        self.records_collected
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn reset(&mut self) {
        self.offset = 0;
        self.token = None;
        self.records_collected = 0;
        self.finished = false;
    }

    pub fn next_count(&self, page_records: usize) -> u32 {
        let records = page_records.clamp(1, MAX_RECORDS_PER_READ);
        (records * self.format.record_len()) as u32
    }

    pub fn advance(
        &mut self,
        request_offset: u64,
        token: SnapshotToken,
        page_bytes: usize,
        page_records: usize,
    ) -> Result<usize, WireError> {
        if self.finished {
            self.reset();
        }
        if request_offset != self.offset {
            return Err(WireError::InvalidOffset);
        }
        if page_bytes > self.format.max_response_bytes() {
            self.reset();
            return Err(WireError::ResponseTooLarge);
        }
        if page_bytes == 0 {
            if request_offset == 0 {
                self.token = Some(token);
            } else if self.token != Some(token) {
                self.reset();
                return Err(WireError::StaleSnapshot);
            }
            self.finished = true;
            return Ok(0);
        }
        let record_len = self.format.record_len();
        if page_bytes < record_len || page_bytes % record_len != 0 {
            return Err(WireError::ShortBuffer);
        }
        let records = page_bytes / record_len;
        let allowed = page_records.clamp(1, MAX_RECORDS_PER_READ);
        if records > allowed {
            return Err(WireError::TooManyRecords);
        }
        if request_offset == 0 {
            self.token = Some(token);
            self.records_collected = 0;
        } else if self.token != Some(token) {
            self.reset();
            return Err(WireError::StaleSnapshot);
        }
        if self.records_collected.saturating_add(records) > MAX_SNAPSHOT_ROWS {
            self.reset();
            return Err(WireError::TooManyRecords);
        }
        self.offset = self.offset.saturating_add(page_bytes as u64);
        self.records_collected += records;
        Ok(records)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CoherentExpectation {
    pub feedback_tick: u64,
    pub prev_drop_count: Option<u32>,
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub rx_bps: u64,
    pub tx_bps: u64,
}

impl CoherentExpectation {
    pub const fn new(
        feedback_tick: u64,
        prev_drop_count: Option<u32>,
        window_start_ms: u64,
        window_end_ms: u64,
        rx_bps: u64,
        tx_bps: u64,
    ) -> Self {
        Self {
            feedback_tick,
            prev_drop_count,
            window_start_ms,
            window_end_ms,
            rx_bps,
            tx_bps,
        }
    }
}

pub fn reconstruct_inspector_r9ms(
    record: &MeshEdgeStatWire,
    prev_drop_count: Option<u32>,
    stale: bool,
) -> FourClassInspectorMultipliers {
    let inputs = R9msReconstructionInputs {
        srtt_us: record.srtt_us,
        rttvar_us: record.rttvar_us,
        min_rtt_us: record.min_rtt_us,
        rx_bps: record.rx_bps,
        tx_bps: record.tx_bps,
        inflight_bytes: record.inflight_bytes,
        drop_count: record.drop_count,
        prev_drop_count,
        state_flags: record.state_flags.bits(),
        wire_feedback_scale_q8: record.feedback_scale_q8,
        stale,
    };
    reconstruct_r9ms_v1(&inputs)
}

fn coherent_snapshot(
    record: &CoherentFeedbackRecord,
    expect: &CoherentExpectation,
    window_drop_count: u32,
) -> RateRingSnapshot {
    RateRingSnapshot {
        window_ms: record.window_ms,
        flags: 0,
        rx_bytes_per_sec: expect.rx_bps,
        tx_bytes_per_sec: expect.tx_bps,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: record.srtt_us,
        rttvar_us: record.rttvar_us,
        min_rtt_us: record.min_rtt_us,
        inflight_bytes: record.inflight_bytes,
        auth_drops_total: record.total_auth_drops,
        recent_auth_drops: window_drop_count,
        security_rejects_total: record.total_security_rejects,
    }
}

/// Verifies a coherent feedback record's published scales, flags, tick,
/// baseline, and measured window against the shared pure curve and the
/// caller's synchronized expectation.
pub fn coherent_feedback_scales_match(
    record: &CoherentFeedbackRecord,
    expect: &CoherentExpectation,
) -> bool {
    if record.version != FEEDBACK_VERSION
        || record.algorithm_version != FEEDBACK_ALGORITHM_VERSION
        || record.window_end_ms < record.window_start_ms
        || record.window_ms > MAX_WINDOW_MS
    {
        return false;
    }
    if record.feedback_tick != expect.feedback_tick
        || expect.prev_drop_count != Some(record.prev_drop_count)
        || record.window_start_ms != expect.window_start_ms
        || record.window_end_ms != expect.window_end_ms
    {
        return false;
    }
    let derived_window = record
        .total_auth_drops
        .saturating_sub(u64::from(record.prev_drop_count))
        .min(u64::from(u32::MAX)) as u32;
    if derived_window != record.window_drop_count {
        return false;
    }
    if !coherent_scales_match(
        record.srtt_us,
        record.rttvar_us,
        record.min_rtt_us,
        expect.rx_bps,
        expect.tx_bps,
        record.inflight_bytes,
        record.window_drop_count,
        record.base_fp10,
        record.elastic_fp10,
    ) {
        return false;
    }
    let snap = coherent_snapshot(record, expect, record.window_drop_count);
    let scales = compute_feedback_scales_with(&snap, record.window_drop_count, false);
    record.flags.contains(CoherentFlags::HEAVY_CONGESTION) == scales.heavy_congestion
        && record.flags.contains(CoherentFlags::SHAPING_ACTIVE) == scales.shaping_active()
}

pub fn reconstruct_inspector_coherent(
    record: &CoherentFeedbackRecord,
    expect: &CoherentExpectation,
    stale: bool,
) -> FourClassInspectorMultipliers {
    let q8 = encode_anon_q8(record.base_fp10[3]);
    let derived_shaping = record.flags.contains(CoherentFlags::SHAPING_ACTIVE)
        || record.base_fp10.iter().any(|scale| *scale < 1024)
        || record.elastic_fp10.iter().any(|scale| *scale < 1024);
    let state_flags = if derived_shaping { EdgeFlags::RBAC_SHAPING.bits() } else { 0 };
    let baseline_known = expect.prev_drop_count.is_some();
    let inputs = R9msReconstructionInputs {
        srtt_us: record.srtt_us,
        rttvar_us: record.rttvar_us,
        min_rtt_us: record.min_rtt_us,
        rx_bps: expect.rx_bps,
        tx_bps: expect.tx_bps,
        inflight_bytes: record.inflight_bytes,
        drop_count: if baseline_known {
            record.prev_drop_count.saturating_add(record.window_drop_count)
        } else {
            record.window_drop_count
        },
        prev_drop_count: if baseline_known {
            Some(record.prev_drop_count)
        } else {
            None
        },
        state_flags,
        wire_feedback_scale_q8: q8,
        stale,
    };
    let mut multipliers = reconstruct_r9ms_v1(&inputs);
    if !stale && baseline_known && coherent_feedback_scales_match(record, expect) {
        let snap = coherent_snapshot(record, expect, record.window_drop_count);
        let scales: ClassFeedbackScales =
            compute_feedback_scales_with(&snap, record.window_drop_count, false);
        return FourClassInspectorMultipliers {
            regime: scales.regime,
            base_fp10: record.base_fp10,
            elastic_fp10: record.elastic_fp10,
            member_metadata_fp10: 1024,
            wire_feedback_scale_q8: q8,
            server_shaping_active: scales.shaping_active()
                || record.flags.contains(CoherentFlags::SHAPING_ACTIVE),
            provenance: ReconstructionProvenance::Synchronized,
        };
    }
    if !stale && !baseline_known && record.srtt_us != 0 {
        multipliers.provenance = ReconstructionProvenance::UnknownDrops;
    }
    multipliers.wire_feedback_scale_q8 = q8;
    multipliers
}


