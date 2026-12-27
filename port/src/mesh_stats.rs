#![forbid(unsafe_code)]

//! Strict little-endian R9CS0001, R9MS v1, and R9CF0001 codecs.
//!
//! Everything is explicit byte encoding/decoding with checked lengths and
//! reserved-bit validation; no raw struct casts or host-endian assumptions.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const R9CS_MAGIC: &[u8; 8] = b"R9CS0001";
pub const R9CS_LEN: usize = 64;
pub const R9MS_MAGIC: &[u8; 4] = b"R9MS";
pub const R9MS_LEN: usize = 96;
pub const R9CF_MAGIC: &[u8; 8] = b"R9CF0001";
pub const R9CF_LEN: usize = 144;
pub const MAX_WINDOW_MS: u32 = 960;
pub const ANON_OWNER_UID: u32 = 0xFFFF_FFFF;
pub const FEDERATED_OWNER_UID_BIT: u32 = 0x8000_0000;
pub const SYSTEM_OWNER_TIER: u8 = 0xFF;
pub const MAX_R9MS_SNAPSHOT_ROWS: usize = 4096;
pub const Q8_SEMANTIC_MIN: u8 = 13;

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

    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::KNOWN_BITS)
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

    /// Typed conversion to edge flags; connection activity bits are dropped by name.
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

impl core::ops::BitOr for ConnFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl core::ops::BitOrAssign for ConnFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl core::ops::BitAnd for ConnFlags {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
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

    pub const fn from_bits_truncate(bits: u16) -> Self {
        Self(bits & Self::KNOWN_BITS)
    }

    pub const fn bits(self) -> u16 {
        self.0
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

impl core::ops::BitOr for EdgeFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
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
    pub fn to_wire(self) -> (u32, u8) {
        match self {
            Self::Anonymous => (ANON_OWNER_UID, 0),
            Self::Federated { uid } => (uid, 1),
            Self::DomainMember { uid } => (uid, 2),
            Self::SystemPool => (0, SYSTEM_OWNER_TIER),
        }
    }

    pub fn from_wire(owner_uid: u32, auth_tier: u8) -> Result<Self, StatDecodeError> {
        match auth_tier {
            0 => {
                if owner_uid == ANON_OWNER_UID {
                    Ok(Self::Anonymous)
                } else {
                    Err(StatDecodeError::InvalidOwner)
                }
            }
            1 => {
                if owner_uid >= FEDERATED_OWNER_UID_BIT && owner_uid != ANON_OWNER_UID {
                    Ok(Self::Federated { uid: owner_uid })
                } else {
                    Err(StatDecodeError::InvalidOwner)
                }
            }
            2 => {
                if owner_uid < FEDERATED_OWNER_UID_BIT {
                    Ok(Self::DomainMember { uid: owner_uid })
                } else {
                    Err(StatDecodeError::InvalidOwner)
                }
            }
            SYSTEM_OWNER_TIER => {
                if owner_uid == 0 {
                    Ok(Self::SystemPool)
                } else {
                    Err(StatDecodeError::InvalidOwner)
                }
            }
            _ => Err(StatDecodeError::InvalidOwner),
        }
    }

    pub fn validate_wire(self) -> Result<(), StatEncodeError> {
        let (uid, tier) = self.to_wire();
        match Self::from_wire(uid, tier) {
            Ok(_) => Ok(()),
            Err(_) => Err(StatEncodeError::InvalidOwner),
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StatDecodeError {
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
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StatEncodeError {
    PolicySeqOverflow,
    InvalidOwner,
    ReservedFlags,
    ReservedLanes,
    InvalidWindow,
    InvalidScale,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PaginationError {
    InvalidOffset,
    ShortBuffer,
    StaleSnapshot,
}

impl core::fmt::Display for StatDecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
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

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

pub fn encode_r9cs(row: &ConnStatWire) -> Vec<u8> {
    let mut out = Vec::with_capacity(R9CS_LEN);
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
    out
}

pub fn decode_r9cs(bytes: &[u8]) -> Result<ConnStatWire, StatDecodeError> {
    if bytes.len() < R9CS_LEN {
        return Err(StatDecodeError::Truncated);
    }
    if bytes.len() > R9CS_LEN {
        return Err(StatDecodeError::TrailingBytes);
    }
    if &bytes[0..8] != R9CS_MAGIC {
        return Err(StatDecodeError::BadMagic);
    }
    let window_ms = le32(&bytes[8..12]);
    if window_ms > MAX_WINDOW_MS {
        return Err(StatDecodeError::InvalidWindow);
    }
    let raw_flags = le32(&bytes[12..16]);
    let flags = ConnFlags::from_bits(raw_flags).ok_or(StatDecodeError::ReservedFlags)?;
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

pub fn encode_r9ms(row: &MeshEdgeStatWire) -> Result<Vec<u8>, StatEncodeError> {
    if row.policy_seq > u32::MAX as u64 {
        return Err(StatEncodeError::PolicySeqOverflow);
    }
    if row.active_lanes & !0x07 != 0 {
        return Err(StatEncodeError::ReservedLanes);
    }
    if row.state_flags.bits() & !EdgeFlags::KNOWN_BITS != 0 {
        return Err(StatEncodeError::ReservedFlags);
    }
    if row.window_ms > MAX_WINDOW_MS {
        return Err(StatEncodeError::InvalidWindow);
    }
    row.owner.validate_wire()?;
    let (owner_uid, auth_tier) = row.owner.to_wire();
    let mut out = Vec::with_capacity(R9MS_LEN);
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

pub fn decode_r9ms(bytes: &[u8]) -> Result<MeshEdgeStatWire, StatDecodeError> {
    if bytes.len() < R9MS_LEN {
        return Err(StatDecodeError::Truncated);
    }
    if bytes.len() > R9MS_LEN {
        return Err(StatDecodeError::TrailingBytes);
    }
    if &bytes[0..4] != R9MS_MAGIC {
        return Err(StatDecodeError::BadMagic);
    }
    if bytes[39] != 0 {
        return Err(StatDecodeError::NonZeroReservedPad);
    }
    let active_lanes = bytes[29];
    if active_lanes & !0x07 != 0 {
        return Err(StatDecodeError::ReservedLanes);
    }
    let state_flags = EdgeFlags::from_bits(le16(&bytes[30..32]))
        .ok_or(StatDecodeError::ReservedFlags)?;
    let window_ms = le32(&bytes[32..36]);
    if window_ms > MAX_WINDOW_MS {
        return Err(StatDecodeError::InvalidWindow);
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
        policy_seq: le32(&bytes[92..96]) as u64,
    })
}

/// Semantic validation of the current v1 Q8 anchor range; structural decode
/// accepts every byte, but the current curve reserves 0..=12.
pub fn validate_r9ms_v1_semantics(row: &MeshEdgeStatWire) -> Result<(), StatDecodeError> {
    if row.feedback_scale_q8 < Q8_SEMANTIC_MIN {
        return Err(StatDecodeError::InvalidQ8);
    }
    if row.window_ms > MAX_WINDOW_MS {
        return Err(StatDecodeError::InvalidWindow);
    }
    Ok(())
}

fn hex16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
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
    pub flags: u16,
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
            version: 1,
            algorithm_version: 1,
            flags: 0,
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
    pub fn encode(&self) -> Result<[u8; R9CF_LEN], StatEncodeError> {
        if self.active_lanes & !0x07 != 0 {
            return Err(StatEncodeError::ReservedLanes);
        }
        if self.flags & !0x03 != 0 {
            return Err(StatEncodeError::ReservedFlags);
        }
        if self.window_ms > MAX_WINDOW_MS || self.window_end_ms < self.window_start_ms {
            return Err(StatEncodeError::InvalidWindow);
        }
        self.owner.validate_wire()?;
        for &scale in self.base_fp10.iter().chain(self.elastic_fp10.iter()) {
            if !(51..=2048).contains(&scale) {
                return Err(StatEncodeError::InvalidScale);
            }
        }
        let (owner_uid, auth_tier) = self.owner.to_wire();
        let mut out = [0u8; R9CF_LEN];
        out[0..8].copy_from_slice(R9CF_MAGIC);
        out[8..10].copy_from_slice(&self.version.to_le_bytes());
        out[10..12].copy_from_slice(&self.algorithm_version.to_le_bytes());
        out[12..14].copy_from_slice(&self.flags.to_le_bytes());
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
        for (i, scale) in self.base_fp10.iter().enumerate() {
            out[128 + i * 2..130 + i * 2].copy_from_slice(&scale.to_le_bytes());
        }
        for (i, scale) in self.elastic_fp10.iter().enumerate() {
            out[136 + i * 2..138 + i * 2].copy_from_slice(&scale.to_le_bytes());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, StatDecodeError> {
        if bytes.len() < R9CF_LEN {
            return Err(StatDecodeError::Truncated);
        }
        if bytes.len() > R9CF_LEN {
            return Err(StatDecodeError::TrailingBytes);
        }
        if &bytes[0..8] != R9CF_MAGIC {
            return Err(StatDecodeError::BadMagic);
        }
        let version = le16(&bytes[8..10]);
        if version != 1 {
            return Err(StatDecodeError::UnsupportedVersion);
        }
        let algorithm_version = le16(&bytes[10..12]);
        if algorithm_version != 1 {
            return Err(StatDecodeError::UnsupportedAlgorithm);
        }
        let flags = le16(&bytes[12..14]);
        if flags & !0x03 != 0 {
            return Err(StatDecodeError::ReservedFlags);
        }
        if le16(&bytes[14..16]) != 0 || le16(&bytes[46..48]) != 0 {
            return Err(StatDecodeError::NonZeroReserved);
        }
        let window_ms = le32(&bytes[20..24]);
        if window_ms > MAX_WINDOW_MS {
            return Err(StatDecodeError::InvalidWindow);
        }
        let window_start_ms = le64(&bytes[72..80]);
        let window_end_ms = le64(&bytes[80..88]);
        if window_end_ms < window_start_ms {
            return Err(StatDecodeError::InvalidWindow);
        }
        let active_lanes = bytes[45];
        if active_lanes & !0x07 != 0 {
            return Err(StatDecodeError::ReservedLanes);
        }
        let owner = OwnerKind::from_wire(le32(&bytes[40..44]), bytes[44])?;
        let mut peer_node_id = [0u8; 16];
        peer_node_id.copy_from_slice(&bytes[24..40]);
        let mut base_fp10 = [0u16; 4];
        let mut elastic_fp10 = [0u16; 4];
        for i in 0..4 {
            base_fp10[i] = le16(&bytes[128 + i * 2..130 + i * 2]);
            elastic_fp10[i] = le16(&bytes[136 + i * 2..138 + i * 2]);
        }
        for &scale in base_fp10.iter().chain(elastic_fp10.iter()) {
            if !(51..=2048).contains(&scale) {
                return Err(StatDecodeError::InvalidScale);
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

pub fn page_record_range(
    total_records: usize,
    record_len: usize,
    offset: u64,
    count: u32,
) -> Result<core::ops::Range<usize>, PaginationError> {
    if record_len == 0 {
        return Err(PaginationError::InvalidOffset);
    }
    let record_len_u64 = record_len as u64;
    if offset % record_len_u64 != 0 {
        return Err(PaginationError::InvalidOffset);
    }
    if (count as usize) < record_len {
        return Err(PaginationError::ShortBuffer);
    }
    let start = (offset / record_len_u64) as usize;
    if start >= total_records {
        return Ok(total_records..total_records);
    }
    let requested = (count as usize) / record_len;
    let end = start.saturating_add(requested).min(total_records);
    Ok(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_overlap_is_named_not_positional() {
        assert_eq!(
            ConnFlags::DEGRADED.to_edge_overlap(),
            EdgeFlags::DEGRADED
        );
        assert_eq!(
            EdgeFlags::RBAC_SHAPING.to_conn_overlap(),
            ConnFlags::RBAC_SHAPING
        );
        assert!(!ConnFlags::BULK_ACTIVE.to_edge_overlap().contains(EdgeFlags::RBAC_SHAPING));
    }
}
