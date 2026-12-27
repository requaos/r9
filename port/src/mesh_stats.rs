#![forbid(unsafe_code)]

//! Frozen M1.0 stub for strict R9CS/R9MS/R9CF codecs; implemented by M1.3.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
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
    pub const fn bits(self) -> u32 { self.0 }
    pub const fn from_bits_truncate(bits: u32) -> Self { Self(bits) }
    pub const fn contains(self, other: Self) -> bool { (self.0 & other.0) == other.0 }
    pub const fn to_edge_overlap(self) -> EdgeFlags { EdgeFlags(0) }
}
impl core::ops::BitOr for ConnFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self { Self(self.0 | rhs.0) }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct EdgeFlags(pub u16);
impl EdgeFlags {
    pub const SOFT_MOUNT: Self = Self(0x0001);
    pub const DEGRADED: Self = Self(0x0002);
    pub const REKEYING: Self = Self(0x0004);
    pub const RELAY_HOP: Self = Self(0x0008);
    pub const RBAC_SHAPING: Self = Self(0x0010);
    pub const fn bits(self) -> u16 { self.0 }
    pub const fn from_bits_truncate(bits: u16) -> Self { Self(bits) }
    pub const fn contains(self, other: Self) -> bool { (self.0 & other.0) == other.0 }
    pub const fn to_conn_overlap(self) -> ConnFlags { ConnFlags(0) }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum OwnerKind {
    #[default]
    Anonymous,
    DomainMember { uid: u32 },
    Federated { uid: u32 },
    SystemPool,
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MeshEdgeStatWire {
    pub policy_seq: u64,
    pub feedback_scale_q8: u8,
    pub state_flags: EdgeFlags,
    pub owner: OwnerKind,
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
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StatEncodeError {
    PolicySeqOverflow,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PaginationError {
    InvalidOffset,
    ShortBuffer,
    StaleSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoherentFeedbackRecord {
    pub policy_seq: u64,
    pub base_fp10: [u16; 4],
}

impl CoherentFeedbackRecord {
    pub fn decode(_bytes: &[u8]) -> Result<Self, StatDecodeError> {
        Ok(Self { policy_seq: 0, base_fp10: [1024; 4] })
    }
    pub fn encode(&self) -> Result<[u8; 144], StatEncodeError> {
        Ok([0u8; 144])
    }
}

pub fn encode_r9cs(_row: &ConnStatWire) -> Vec<u8> {
    Vec::new()
}
pub fn decode_r9cs(_bytes: &[u8]) -> Result<ConnStatWire, StatDecodeError> {
    Err(StatDecodeError::Truncated)
}
pub fn format_r9cs_text(_row: &ConnStatWire) -> String {
    String::new()
}
pub fn encode_r9ms(_row: &MeshEdgeStatWire) -> Result<Vec<u8>, StatEncodeError> {
    Err(StatEncodeError::PolicySeqOverflow)
}
pub fn decode_r9ms(_bytes: &[u8]) -> Result<MeshEdgeStatWire, StatDecodeError> {
    Err(StatDecodeError::Truncated)
}
pub fn format_r9ms_line(_row: &MeshEdgeStatWire) -> String {
    String::new()
}
pub fn page_record_range(
    _total_records: usize,
    _record_len: usize,
    _offset: u64,
    _count: u32,
) -> Result<core::ops::Range<usize>, PaginationError> {
    Err(PaginationError::ShortBuffer)
}
