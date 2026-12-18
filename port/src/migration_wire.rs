//! migration_wire — the canonical, zero-`unsafe` codecs for the
//! `EXT_OBINARY` migration payloads and the `Treclaim`/`Rreclaim` live-swap
//! batch bodies (ADR-008 Rev 2).
//!
//! Every record is a fixed little-endian byte layout written and read field by
//! field with `to_le_bytes`/`from_le_bytes`; no wire byte is a memory image of
//! a Rust type.  Every reserved byte must be zero on encode and is verified
//! zero on decode (`MigWireError::NonZeroReserved`).
//!
//! The shared vocabulary is re-exported, never redefined: [`StatefulHandle`],
//! [`StatelessCap`] and [`VolatilityClass`] come from [`crate::fid`];
//! [`EXT_OBINARY`], [`EXT_QID_VOLATILITY`], [`TRECLAIM`] and [`RRECLAIM`] from
//! [`crate::chan`].
#![no_std]
#![allow(unused_attributes)] // `#![no_std]` documents the module contract; the crate root sets it.

use crypto::mac::{BLAKE3_KEY_LEN, BLAKE3_OUT_LEN, Blake3};

pub use crate::chan::wire::{RRECLAIM, TRECLAIM};
pub use crate::chan::{EXT_OBINARY, EXT_QID_VOLATILITY};
pub use crate::devgpu::VIRTIO_GPU_CAPSET_VENUS;
pub use crate::fid::{STATELESS_CAP_LEN, StatefulHandle, StatelessCap, VolatilityClass};

// ---------------------------------------------------------------------------
// Magic constants and protocol ceilings
// ---------------------------------------------------------------------------

pub const R9_DIRTY_MAGIC: [u8; 8] = *b"R9DIRTY1";
pub const R9_PSNAP_MAGIC: [u8; 8] = *b"R9PSNAP1";
pub const R9_GPUST_MAGIC: [u8; 8] = *b"R9GPUST1";
pub const R9_VENUS_MAGIC: [u8; 8] = *b"R9VENUS1";
pub const R9_VMSNP_MAGIC: [u8; 8] = *b"R9VMSNP1";
pub const R9_TRECLAIM_MAGIC: [u8; 8] = *b"R9TRCLM1";
pub const R9_RRECLAIM_MAGIC: [u8; 8] = *b"R9RRCLM1";

pub const MIG_WIRE_VERSION: u16 = 1;

/// Architecture identifiers defined by this wire version.
#[repr(u16)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigArch {
    X86_64 = 1,
    Aarch64 = 2,
}

impl MigArch {
    pub const fn from_u16(v: u16) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::X86_64),
            2 => Ok(Self::Aarch64),
            _ => Err(MigWireError::UnsupportedArch(v)),
        }
    }
}

/// Distinguishes `#p` (`/proc/<pid>/dirty`) from `#V` (`/dev/vm/<id>/dirty`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DirtyDomain {
    ProcessMm = 1,
    VmGuestPhys = 2,
}

impl DirtyDomain {
    pub const fn from_u8(v: u8) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::ProcessMm),
            2 => Ok(Self::VmGuestPhys),
            _ => Err(MigWireError::InvalidDomain(v)),
        }
    }
}

pub const MAX_DIRTY_SEGMENTS: u16 = 256;
pub const MAX_ROARING_STREAM_BYTES: u32 = 8 * 1024 * 1024;
pub const MAX_SNAP_THREADS: u16 = 256;
pub const MAX_SNAP_FDS: u16 = 4096;
pub const MAX_SNAP_NS_MOUNTS: u16 = 8192;
/// The longest `R9PSNAP1` stream: the target installs a snapshot in one
/// Twrite, and devmnt's msize ceiling is 1 MiB less IOHDRSZ (24).
pub const MAX_SNAP_BYTES: u32 = 1024 * 1024 - 24;
pub const MAX_GPU_RESOURCES: u32 = 4096;
pub const MAX_VENUS_REPLAY_BYTES: u32 = 16 * 1024 * 1024;
pub const MAX_VM_VCPUS: u16 = 64;
pub const MAX_RECLAIM_BATCH: u16 = 1024;

/// `proc_sec_flags` bits (`RFCKEY`/`RFNOLEGACY`/`NOSWAP`/`PRIVATE`).
pub const PROC_SEC_RFNOLEGACY: u32 = 1 << 0;
pub const PROC_SEC_RFCKEY: u32 = 1 << 1;
pub const PROC_SEC_NOSWAP: u32 = 1 << 2;
pub const PROC_SEC_PRIVATE: u32 = 1 << 3;
pub const PROC_SEC_KNOWN_MASK: u32 = 0x0000_000F;

pub const DIRTY_FLAG_FROZEN_FINAL: u16 = 1 << 0;
pub const DIRTY_FLAG_CLEARED_ON_READ: u16 = 1 << 1;
pub const DIRTY_FLAG_HAS_SHARED_SEG: u16 = 1 << 2;
pub const DIRTY_FLAG_KNOWN_MASK: u16 = 0x0007;

pub const SEG_FLAG_READ: u16 = 1 << 0;
pub const SEG_FLAG_WRITE: u16 = 1 << 1;
pub const SEG_FLAG_EXEC: u16 = 1 << 2;
pub const SEG_FLAG_SHARED: u16 = 1 << 3;
pub const SEG_FLAG_VENTI_BACKED: u16 = 1 << 4;
pub const SEG_FLAG_KNOWN_MASK: u16 = 0x001F;

pub const GRES_FLAG_BLOB: u16 = 1 << 0;
pub const GRES_FLAG_3D_PIPE: u16 = 1 << 1;
pub const GRES_FLAG_HOST_VISIBLE: u16 = 1 << 2;
pub const GRES_FLAG_VENTI_SCORE: u16 = 1 << 3;
pub const GRES_FLAG_RIO_SURFACE: u16 = 1 << 4;
pub const GRES_FLAG_MUTABLE_VRAM: u16 = 1 << 5;
pub const GRES_FLAG_KNOWN_MASK: u16 = 0x003F;

/// The two `irqchip_kind` values; each must match the header's `arch`.
pub const IRQCHIP_X86_LAPIC_IOAPIC: u16 = 1;
pub const IRQCHIP_AARCH64_VGICV3: u16 = 2;

pub const RECLAIM_FLAG_LIVE_SWAP: u16 = 1 << 0;
pub const RECLAIM_FLAG_ATOMIC_2PL: u16 = 1 << 1;
pub const RECLAIM_FLAG_KNOWN_MASK: u16 = 0x0003;

pub const RECLAIM_STATUS_COMMITTED: u16 = 0;
pub const RECLAIM_STATUS_ABORTED_VALIDATION: u16 = 1;
pub const RECLAIM_STATUS_ABORTED_CRL: u16 = 2;
pub const RECLAIM_STATUS_ABORTED_CONFLICT: u16 = 3;

/// Domain separation for the `handoff_proof` keyed BLAKE3 MAC.
pub const HANDOFF_PROOF_DOMAIN: &[u8] = b"r9 live fid swap";
/// The `handoff_proof` length in bytes (the full BLAKE3 output).
pub const HANDOFF_PROOF_LEN: usize = BLAKE3_OUT_LEN;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigWireError {
    BufferTooSmall { needed: usize, got: usize },
    BadMagic,
    UnsupportedVersion(u16),
    UnsupportedArch(u16),
    InvalidDomain(u8),
    UnknownFlags(u32),
    NonZeroReserved,
    UnalignedLength(u32),
    CountExceedsCeiling { count: u32, max: u32 },
    NonMigratablePrivateProcess,
    MissingVentiScore,
    UnexpectedVentiScore,
    InvalidRoaringContainer,
    InvalidFdRecordKind(u8),
    InvalidVenusCapset(u32),
    InvalidFenceCounter,
    InvalidVenusCmdType(u16),
    InvalidVcpuCount(u16),
    SameSourceAndTargetNode,
    EmptyReclaimBatch,
    ImmutableHandleInLiveSwap,
    EmptyDirtySegment,
    OverlappingSegments,
    InvalidWsysSurface,
    HandoffProofMismatch,
    Wire(&'static str),
}

impl From<&'static str> for MigWireError {
    fn from(e: &'static str) -> Self {
        Self::Wire(e)
    }
}

// ---------------------------------------------------------------------------
// Little-endian and zero-padding helpers
// ---------------------------------------------------------------------------

#[inline]
const fn align_up_8_u32(n: u32) -> Option<u32> {
    match n.checked_add(7) {
        Some(v) => Some(v & !7),
        None => None,
    }
}

#[inline]
fn check_all_zero(slice: &[u8]) -> Result<(), MigWireError> {
    if slice.iter().any(|&b| b != 0) {
        return Err(MigWireError::NonZeroReserved);
    }
    Ok(())
}

#[inline]
fn is_all_zero_32(arr: &[u8; 32]) -> bool {
    arr.iter().fold(0u8, |acc, &b| acc | b) == 0
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

#[inline]
fn read_arr<const N: usize>(buf: &[u8], off: usize) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(&buf[off..off + N]);
    out
}

// ---------------------------------------------------------------------------
// 1. Dirty tracking stream (`/proc/<pid>/dirty` and `/dev/vm/<id>/dirty`)
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtyMapHeader {
    pub arch: MigArch,
    pub domain: DirtyDomain,
    pub flags: u16,
    pub generation: u32,
    pub dirty_page_count: u64,
    pub roaring_byte_len: u32,
    pub proc_sec_flags: u32,
    pub mm_epoch: u64,
    pub segment_count: u16,
    pub container_count: u16,
}

impl DirtyMapHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_DIRTY_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12] = self.domain as u8;
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        out[16..20].copy_from_slice(&self.generation.to_le_bytes());
        out[20..24].copy_from_slice(&self.roaring_byte_len.to_le_bytes());
        out[24..32].copy_from_slice(&self.dirty_page_count.to_le_bytes());
        out[32..36].copy_from_slice(&self.proc_sec_flags.to_le_bytes());
        out[36..38].copy_from_slice(&self.segment_count.to_le_bytes());
        out[38..40].copy_from_slice(&self.container_count.to_le_bytes());
        out[40..48].copy_from_slice(&self.mm_epoch.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_DIRTY_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[13..14])?;
        check_all_zero(&buf[48..64])?;

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            domain: DirtyDomain::from_u8(buf[12])?,
            flags: read_u16_le(buf, 14),
            generation: read_u32_le(buf, 16),
            roaring_byte_len: read_u32_le(buf, 20),
            dirty_page_count: read_u64_le(buf, 24),
            proc_sec_flags: read_u32_le(buf, 32),
            segment_count: read_u16_le(buf, 36),
            container_count: read_u16_le(buf, 38),
            mm_epoch: read_u64_le(buf, 40),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !DIRTY_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if (self.proc_sec_flags & !PROC_SEC_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.proc_sec_flags));
        }
        if (self.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(MigWireError::NonMigratablePrivateProcess);
        }
        if self.segment_count > MAX_DIRTY_SEGMENTS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.segment_count as u32,
                max: MAX_DIRTY_SEGMENTS as u32,
            });
        }
        if (self.roaring_byte_len & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.roaring_byte_len));
        }
        if self.roaring_byte_len > MAX_ROARING_STREAM_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.roaring_byte_len,
                max: MAX_ROARING_STREAM_BYTES,
            });
        }
        Ok(())
    }
}

/// One 64-byte virtual or guest-physical page segment; the optional 32-byte
/// Venti score lets an immutable segment bypass the wire.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtySegmentDesc {
    pub base_page: u64,
    pub page_count: u64,
    pub seg_flags: u16,
    pub volatility: VolatilityClass,
    pub backing_score: [u8; 32],
}

impl DirtySegmentDesc {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&self.base_page.to_le_bytes());
        out[8..16].copy_from_slice(&self.page_count.to_le_bytes());
        out[16..18].copy_from_slice(&self.seg_flags.to_le_bytes());
        out[18] = self.volatility.as_byte();
        out[32..64].copy_from_slice(&self.backing_score);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[19..32])?;

        let desc = Self {
            base_page: read_u64_le(buf, 0),
            page_count: read_u64_le(buf, 8),
            seg_flags: read_u16_le(buf, 16),
            volatility: VolatilityClass::from_byte(buf[18])?,
            backing_score: read_arr(buf, 32),
        };
        desc.validate()?;
        Ok(desc)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.seg_flags & !SEG_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.seg_flags as u32));
        }
        if self.page_count == 0 {
            return Err(MigWireError::EmptyDirtySegment);
        }
        if self.base_page.checked_add(self.page_count).is_none() {
            return Err(MigWireError::CountExceedsCeiling { count: u32::MAX, max: 0 });
        }
        let has_score = !is_all_zero_32(&self.backing_score);
        if (self.seg_flags & SEG_FLAG_VENTI_BACKED) != 0 {
            if !has_score || self.volatility != VolatilityClass::Immutable {
                return Err(MigWireError::MissingVentiScore);
            }
        } else if has_score {
            return Err(MigWireError::UnexpectedVentiScore);
        }
        Ok(())
    }

    /// Validate a whole table with [`validate_dirty_segment_set`].
    pub fn validate_set(segments: &[DirtySegmentDesc]) -> Result<(), MigWireError> {
        validate_dirty_segment_set(segments)
    }
}

/// Validate a segment table as a canonical, sorted, non-overlapping set.
pub fn validate_dirty_segment_set(segments: &[DirtySegmentDesc]) -> Result<(), MigWireError> {
    if segments.len() > MAX_DIRTY_SEGMENTS as usize {
        return Err(MigWireError::CountExceedsCeiling {
            count: segments.len() as u32,
            max: MAX_DIRTY_SEGMENTS as u32,
        });
    }
    let mut prev_end = 0u64;
    for (i, seg) in segments.iter().enumerate() {
        seg.validate()?;
        let end = seg
            .base_page
            .checked_add(seg.page_count)
            .ok_or(MigWireError::CountExceedsCeiling { count: u32::MAX, max: 0 })?;
        if i > 0 && seg.base_page < prev_end {
            return Err(MigWireError::OverlappingSegments);
        }
        prev_end = end;
    }
    Ok(())
}

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RoaringContainerKind {
    Array = 1,
    Bitmap = 2,
    Run = 3,
}

impl RoaringContainerKind {
    pub const fn from_u8(v: u8) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::Array),
            2 => Ok(Self::Bitmap),
            3 => Ok(Self::Run),
            _ => Err(MigWireError::InvalidRoaringContainer),
        }
    }
}

/// The 16-byte header before each 256 MiB (`65,536 x 4 KiB`) Roaring
/// container payload.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RoaringContainerHdr {
    pub high_key: u32,
    pub kind: RoaringContainerKind,
    pub cardinality_minus_one: u16,
    pub payload_byte_len: u32,
}

impl RoaringContainerHdr {
    pub const LEN: usize = 16;

    pub fn padded_record_len(&self) -> Result<usize, MigWireError> {
        let aligned =
            align_up_8_u32(self.payload_byte_len).ok_or(MigWireError::InvalidRoaringContainer)?;
        Ok(Self::LEN + aligned as usize)
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.high_key.to_le_bytes());
        out[4] = self.kind as u8;
        out[6..8].copy_from_slice(&self.cardinality_minus_one.to_le_bytes());
        out[8..12].copy_from_slice(&self.payload_byte_len.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[5..6])?;
        check_all_zero(&buf[12..16])?;

        let hdr = Self {
            high_key: read_u32_le(buf, 0),
            kind: RoaringContainerKind::from_u8(buf[4])?,
            cardinality_minus_one: read_u16_le(buf, 6),
            payload_byte_len: read_u32_le(buf, 8),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        let card = (self.cardinality_minus_one as u32) + 1;
        match self.kind {
            RoaringContainerKind::Array => {
                if card > 4096 || self.payload_byte_len != card * 2 {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
            RoaringContainerKind::Bitmap => {
                if card <= 4096 || self.payload_byte_len != 8192 {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
            RoaringContainerKind::Run => {
                if self.payload_byte_len == 0
                    || (self.payload_byte_len & 0x3) != 0
                    || self.payload_byte_len > 8192
                    || self.payload_byte_len / 4 > card
                {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 2. Process snapshot (`/proc/<pid>/snap`)
// ---------------------------------------------------------------------------

/// `R9PSNAP1` header versions: 1 carries u16 fd and mount counts at 22 and
/// 24; 2 carries them as u32 at 36 and 40 (22..28 zero).  The records are
/// the same in both: their u32 mount slots keep the high half in bytes v1
/// reserved as zero, so every v1 record is a v2 record.
pub const PSNAP_WIRE_V1: u16 = 1;
pub const PSNAP_WIRE_VERSION: u16 = 2;
/// Only identity-aware consumers can account for the mandatory v3 trailer.
pub const PSNAP_WIRE_V3: u16 = 3;

fn check_login_size(version: u16, len: u32) -> Result<(), MigWireError> {
    use crypto::identity::login::{HEADER, MAX_BYTES};
    if version == PSNAP_WIRE_V3 {
        if !(HEADER..=MAX_BYTES).contains(&(len as usize)) {
            return Err(MigWireError::CountExceedsCeiling { count: len, max: MAX_BYTES as u32 });
        }
    } else if len != 0 {
        return Err(MigWireError::NonZeroReserved);
    }
    Ok(())
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ProcSnapHeader {
    pub arch: MigArch,
    pub proc_sec_flags: u32,
    pub pid: u32,
    pub thread_count: u16,
    pub fd_count: u32,
    pub ns_mount_count: u32,
    pub ureg_blob_bytes: u32,
    pub ns_blob_bytes: u32,
}

impl ProcSnapHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        self.encode_as(out, PSNAP_WIRE_VERSION)
    }

    /// Encode as `version` (a v1 header for an older peer refuses counts
    /// past u16).
    pub fn encode_as(&self, out: &mut [u8], version: u16) -> Result<usize, MigWireError> {
        if version == PSNAP_WIRE_V3 {
            return Err(MigWireError::UnsupportedVersion(version));
        }
        self.encode_envelope(out, version, 0)
    }

    pub(crate) fn encode_envelope(&self, out: &mut [u8], version: u16, login_bytes: u32) -> Result<usize, MigWireError> {
        check_login_size(version, login_bytes)?;
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_PSNAP_MAGIC);
        out[8..10].copy_from_slice(&version.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12..16].copy_from_slice(&self.proc_sec_flags.to_le_bytes());
        out[16..20].copy_from_slice(&self.pid.to_le_bytes());
        out[20..22].copy_from_slice(&self.thread_count.to_le_bytes());
        match version {
            PSNAP_WIRE_V1 => {
                let narrow = |n: u32| {
                    u16::try_from(n).map_err(|_| MigWireError::CountExceedsCeiling { count: n, max: u16::MAX as u32 })
                };
                out[22..24].copy_from_slice(&narrow(self.fd_count)?.to_le_bytes());
                out[24..26].copy_from_slice(&narrow(self.ns_mount_count)?.to_le_bytes());
            }
            PSNAP_WIRE_VERSION | PSNAP_WIRE_V3 => {
                out[36..40].copy_from_slice(&self.fd_count.to_le_bytes());
                out[40..44].copy_from_slice(&self.ns_mount_count.to_le_bytes());
                if version == PSNAP_WIRE_V3 {
                    out[44..48].copy_from_slice(&login_bytes.to_le_bytes());
                }
            }
            v => return Err(MigWireError::UnsupportedVersion(v)),
        }
        out[28..32].copy_from_slice(&self.ureg_blob_bytes.to_le_bytes());
        out[32..36].copy_from_slice(&self.ns_blob_bytes.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        Self::decode_versioned(buf).map(|(hdr, _)| hdr)
    }

    /// The whole stream's length as this header declares it.
    pub fn stream_len(&self) -> u64 {
        Self::LEN as u64
            + self.ureg_blob_bytes as u64
            + self.fd_count as u64 * SnapFdRecord::LEN as u64
            + self.ns_blob_bytes as u64
    }

    /// The header and the version it was written as (1 or 2).
    pub fn decode_versioned(buf: &[u8]) -> Result<(Self, u16), MigWireError> {
        // Header-only consumers (including migd) must not discard an identity.
        if buf.len() >= Self::LEN && buf[..8] == R9_PSNAP_MAGIC && read_u16_le(buf, 8) == PSNAP_WIRE_V3 {
            return Err(MigWireError::UnsupportedVersion(PSNAP_WIRE_V3));
        }
        let (hdr, ver, _) = Self::decode_envelope(buf)?;
        Ok((hdr, ver))
    }

    pub(crate) fn decode_envelope(buf: &[u8]) -> Result<(Self, u16, u32), MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_PSNAP_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        let (fd_count, ns_mount_count) = match ver {
            PSNAP_WIRE_V1 => {
                check_all_zero(&buf[26..28])?;
                check_all_zero(&buf[36..64])?;
                (read_u16_le(buf, 22) as u32, read_u16_le(buf, 24) as u32)
            }
            PSNAP_WIRE_VERSION | PSNAP_WIRE_V3 => {
                check_all_zero(&buf[22..28])?;
                check_all_zero(&buf[48..64])?;
                check_login_size(ver, read_u32_le(buf, 44))?;
                (read_u32_le(buf, 36), read_u32_le(buf, 40))
            }
            v => return Err(MigWireError::UnsupportedVersion(v)),
        };

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            proc_sec_flags: read_u32_le(buf, 12),
            pid: read_u32_le(buf, 16),
            thread_count: read_u16_le(buf, 20),
            fd_count,
            ns_mount_count,
            ureg_blob_bytes: read_u32_le(buf, 28),
            ns_blob_bytes: read_u32_le(buf, 32),
        };
        hdr.validate()?;
        Ok((hdr, ver, read_u32_le(buf, 44)))
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.proc_sec_flags & !PROC_SEC_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.proc_sec_flags));
        }
        if (self.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(MigWireError::NonMigratablePrivateProcess);
        }
        if self.thread_count == 0 || self.thread_count > MAX_SNAP_THREADS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.thread_count as u32,
                max: MAX_SNAP_THREADS as u32,
            });
        }
        if self.fd_count > MAX_SNAP_FDS as u32 {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.fd_count,
                max: MAX_SNAP_FDS as u32,
            });
        }
        if self.ns_mount_count > MAX_SNAP_NS_MOUNTS as u32 {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.ns_mount_count,
                max: MAX_SNAP_NS_MOUNTS as u32,
            });
        }
        if (self.ureg_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.ureg_blob_bytes));
        }
        if (self.ns_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.ns_blob_bytes));
        }
        Ok(())
    }
}

/// The three payload shapes of a [`SnapFdRecord`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SnapFdPayload {
    /// Migrates via `Treclaim(LIVE_SWAP)`; `handle.gen` is never zero.
    Stateful {
        handle: StatefulHandle,
        lease_generation: u64,
        volatility: VolatilityClass,
        chan_untrusted_wire: bool,
    },
    /// Migrates client-side with zero RPCs.
    Stateless { cap: StatelessCap },
    /// Node-local synthetic device, rebound locally on the target.
    LocalSynthetic { dev_letter: u8, sub_kind: u8 },
}

pub const FD_KIND_STATEFUL: u8 = 1;
pub const FD_KIND_STATELESS: u8 = 2;
pub const FD_KIND_LOCAL_DEV: u8 = 3;

/// One 64-byte open file descriptor record inside `/proc/<pid>/snap`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SnapFdRecord {
    pub fd: u32,
    pub open_mode: u8,
    /// Low half at 6..8, high half at 62..64 (zero in every v1 record).
    pub mount_slot: u32,
    pub offset: u64,
    pub payload: SnapFdPayload,
}

impl SnapFdRecord {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fd.to_le_bytes());
        out[5] = self.open_mode;
        out[6..8].copy_from_slice(&(self.mount_slot as u16).to_le_bytes());
        out[62..64].copy_from_slice(&((self.mount_slot >> 16) as u16).to_le_bytes());
        out[8..16].copy_from_slice(&self.offset.to_le_bytes());

        match self.payload {
            SnapFdPayload::Stateful {
                handle,
                lease_generation,
                volatility,
                chan_untrusted_wire,
            } => {
                out[4] = FD_KIND_STATEFUL;
                out[16..24].copy_from_slice(&handle.to_wire());
                out[24..32].copy_from_slice(&lease_generation.to_le_bytes());
                out[32] = volatility.as_byte();
                out[33] = u8::from(chan_untrusted_wire);
            }
            SnapFdPayload::Stateless { cap } => {
                out[4] = FD_KIND_STATELESS;
                out[16..16 + STATELESS_CAP_LEN].copy_from_slice(&cap.to_wire());
            }
            SnapFdPayload::LocalSynthetic { dev_letter, sub_kind } => {
                out[4] = FD_KIND_LOCAL_DEV;
                out[16] = dev_letter;
                out[17] = sub_kind;
            }
        }
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        let fd = read_u32_le(buf, 0);
        let kind = buf[4];
        let open_mode = buf[5];
        let mount_slot = read_u16_le(buf, 6) as u32 | (read_u16_le(buf, 62) as u32) << 16;
        let offset = read_u64_le(buf, 8);

        let payload = match kind {
            FD_KIND_STATEFUL => {
                check_all_zero(&buf[34..62])?;
                if buf[33] > 1 {
                    return Err(MigWireError::NonZeroReserved);
                }
                SnapFdPayload::Stateful {
                    handle: StatefulHandle::from_wire(&read_arr(buf, 16))?,
                    lease_generation: read_u64_le(buf, 24),
                    volatility: VolatilityClass::from_byte(buf[32])?,
                    chan_untrusted_wire: buf[33] == 1,
                }
            }
            FD_KIND_STATELESS => {
                check_all_zero(&buf[16 + STATELESS_CAP_LEN..62])?;
                SnapFdPayload::Stateless { cap: StatelessCap::from_wire(&read_arr(buf, 16)) }
            }
            FD_KIND_LOCAL_DEV => {
                check_all_zero(&buf[18..62])?;
                SnapFdPayload::LocalSynthetic { dev_letter: buf[16], sub_kind: buf[17] }
            }
            other => return Err(MigWireError::InvalidFdRecordKind(other)),
        };

        let rec = Self { fd, open_mode, mount_slot, offset, payload };
        rec.validate()?;
        Ok(rec)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if let SnapFdPayload::Stateful { handle, .. } = self.payload
            && handle.r#gen == 0
        {
            return Err(MigWireError::Wire("fid: a StatefulHandle's generation is zero (D-10)"));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 3. `#G` Venus state and the `r9-venus` replay ring
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuStateHeader {
    pub ctx_id: u32,
    pub capset_id: u32,
    pub virtio_feature_mask: u64,
    pub next_fence_id: u64,
    pub resource_count: u32,
    pub replay_shm_seg_idx: u16,
}

impl GpuStateHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_GPUST_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.replay_shm_seg_idx.to_le_bytes());
        out[12..16].copy_from_slice(&self.ctx_id.to_le_bytes());
        out[16..20].copy_from_slice(&self.capset_id.to_le_bytes());
        out[20..24].copy_from_slice(&self.resource_count.to_le_bytes());
        out[24..32].copy_from_slice(&self.virtio_feature_mask.to_le_bytes());
        out[32..40].copy_from_slice(&self.next_fence_id.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_GPUST_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            replay_shm_seg_idx: read_u16_le(buf, 10),
            ctx_id: read_u32_le(buf, 12),
            capset_id: read_u32_le(buf, 16),
            resource_count: read_u32_le(buf, 20),
            virtio_feature_mask: read_u64_le(buf, 24),
            next_fence_id: read_u64_le(buf, 32),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.capset_id != VIRTIO_GPU_CAPSET_VENUS {
            return Err(MigWireError::InvalidVenusCapset(self.capset_id));
        }
        if self.next_fence_id == 0 {
            return Err(MigWireError::InvalidFenceCounter);
        }
        if self.resource_count > MAX_GPU_RESOURCES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.resource_count,
                max: MAX_GPU_RESOURCES,
            });
        }
        Ok(())
    }
}

/// One 64-byte `#G` resource descriptor.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuResourceDesc {
    pub res_id: u32,
    pub blob_mem_type: u16,
    pub flags: u16,
    pub byte_size: u64,
    pub blob_id: u64,
    pub wsys_surface_id: u32,
    pub venti_score: [u8; 32],
}

impl GpuResourceDesc {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.res_id.to_le_bytes());
        out[4..6].copy_from_slice(&self.blob_mem_type.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.byte_size.to_le_bytes());
        out[16..24].copy_from_slice(&self.blob_id.to_le_bytes());
        out[24..28].copy_from_slice(&self.wsys_surface_id.to_le_bytes());
        out[32..64].copy_from_slice(&self.venti_score);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[28..32])?;

        let desc = Self {
            res_id: read_u32_le(buf, 0),
            blob_mem_type: read_u16_le(buf, 4),
            flags: read_u16_le(buf, 6),
            byte_size: read_u64_le(buf, 8),
            blob_id: read_u64_le(buf, 16),
            wsys_surface_id: read_u32_le(buf, 24),
            venti_score: read_arr(buf, 32),
        };
        desc.validate()?;
        Ok(desc)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !GRES_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if self.res_id == 0 {
            return Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 });
        }
        if (self.flags & GRES_FLAG_BLOB) != 0 && (self.byte_size & 0xFFF) != 0 {
            return Err(MigWireError::UnalignedLength(self.byte_size as u32));
        }
        let has_score = !is_all_zero_32(&self.venti_score);
        if (self.flags & GRES_FLAG_VENTI_SCORE) != 0 {
            if !has_score {
                return Err(MigWireError::MissingVentiScore);
            }
        } else if has_score {
            return Err(MigWireError::UnexpectedVentiScore);
        }
        if (self.flags & GRES_FLAG_RIO_SURFACE) != 0 && self.wsys_surface_id == 0 {
            return Err(MigWireError::InvalidWsysSurface);
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayHeader {
    pub record_count: u32,
    pub payload_byte_len: u32,
    pub head_seq: u64,
    pub tail_seq: u64,
}

impl VenusReplayHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_VENUS_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[16..20].copy_from_slice(&self.record_count.to_le_bytes());
        out[20..24].copy_from_slice(&self.payload_byte_len.to_le_bytes());
        out[24..32].copy_from_slice(&self.head_seq.to_le_bytes());
        out[32..40].copy_from_slice(&self.tail_seq.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_VENUS_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[10..16])?;
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            record_count: read_u32_le(buf, 16),
            payload_byte_len: read_u32_le(buf, 20),
            head_seq: read_u64_le(buf, 24),
            tail_seq: read_u64_le(buf, 32),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.payload_byte_len & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.payload_byte_len));
        }
        if self.payload_byte_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.payload_byte_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        if self.head_seq > self.tail_seq {
            return Err(MigWireError::CountExceedsCeiling { count: 1, max: 0 });
        }
        Ok(())
    }
}

#[repr(u16)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum VenusCmdKind {
    CreateInstance = 1,
    CreateDevice = 2,
    CreateShaderModuleSpv = 3,
    CreateDescriptorLayout = 4,
    CreatePipelineLayout = 5,
    CreateComputePipeline = 6,
    CreateGraphicsPipeline = 7,
    AllocateAndBindBlob = 8,
    CreateSamplerOrView = 9,
}

impl VenusCmdKind {
    pub const fn from_u16(v: u16) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::CreateInstance),
            2 => Ok(Self::CreateDevice),
            3 => Ok(Self::CreateShaderModuleSpv),
            4 => Ok(Self::CreateDescriptorLayout),
            5 => Ok(Self::CreatePipelineLayout),
            6 => Ok(Self::CreateComputePipeline),
            7 => Ok(Self::CreateGraphicsPipeline),
            8 => Ok(Self::AllocateAndBindBlob),
            9 => Ok(Self::CreateSamplerOrView),
            _ => Err(MigWireError::InvalidVenusCmdType(v)),
        }
    }
}

/// The 16-byte prefix of one replayable Venus creation command.  A resource
/// binding travels in the command payload, not in this header.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayRecordHdr {
    pub cmd_kind: VenusCmdKind,
    pub object_handle_id: u64,
    pub venus_pkt_len: u32,
}

impl VenusReplayRecordHdr {
    pub const LEN: usize = 16;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        if self.venus_pkt_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.venus_pkt_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        out[..Self::LEN].fill(0);
        out[0..2].copy_from_slice(&(self.cmd_kind as u16).to_le_bytes());
        out[4..8].copy_from_slice(&self.venus_pkt_len.to_le_bytes());
        out[8..16].copy_from_slice(&self.object_handle_id.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[2..4])?;
        let venus_pkt_len = read_u32_le(buf, 4);
        if venus_pkt_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: venus_pkt_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        Ok(Self {
            cmd_kind: VenusCmdKind::from_u16(read_u16_le(buf, 0))?,
            object_handle_id: read_u64_le(buf, 8),
            venus_pkt_len,
        })
    }
}

// ---------------------------------------------------------------------------
// 4. `#V` microVM architectural snapshot (`/dev/vm/<id>/regs`)
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VmStateHeader {
    pub arch: MigArch,
    pub vcpu_count: u16,
    pub irqchip_kind: u16,
    pub guest_ram_pages: u64,
    pub tsc_or_cntvoff: u64,
    pub vcpu_blob_bytes: u32,
    pub irqchip_blob_bytes: u32,
}

impl VmStateHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_VMSNP_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12..14].copy_from_slice(&self.vcpu_count.to_le_bytes());
        out[14..16].copy_from_slice(&self.irqchip_kind.to_le_bytes());
        out[16..24].copy_from_slice(&self.guest_ram_pages.to_le_bytes());
        out[24..32].copy_from_slice(&self.tsc_or_cntvoff.to_le_bytes());
        out[32..36].copy_from_slice(&self.vcpu_blob_bytes.to_le_bytes());
        out[36..40].copy_from_slice(&self.irqchip_blob_bytes.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_VMSNP_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            vcpu_count: read_u16_le(buf, 12),
            irqchip_kind: read_u16_le(buf, 14),
            guest_ram_pages: read_u64_le(buf, 16),
            tsc_or_cntvoff: read_u64_le(buf, 24),
            vcpu_blob_bytes: read_u32_le(buf, 32),
            irqchip_blob_bytes: read_u32_le(buf, 36),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.vcpu_count == 0 || self.vcpu_count > MAX_VM_VCPUS {
            return Err(MigWireError::InvalidVcpuCount(self.vcpu_count));
        }
        let expected_irqchip = match self.arch {
            MigArch::X86_64 => IRQCHIP_X86_LAPIC_IOAPIC,
            MigArch::Aarch64 => IRQCHIP_AARCH64_VGICV3,
        };
        if self.irqchip_kind != expected_irqchip {
            return Err(MigWireError::UnsupportedArch(self.irqchip_kind));
        }
        if (self.vcpu_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.vcpu_blob_bytes));
        }
        if (self.irqchip_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.irqchip_blob_bytes));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 5. `Treclaim`/`Rreclaim` live-swap batch cutover (`MeshLane::Control`)
// ---------------------------------------------------------------------------

/// The 96-byte request header (`64B` metadata plus the `32B` proof) inside
/// `Opcode::Treclaim (136)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TreclaimBatchHdr {
    pub flags: u16,
    pub entry_count: u16,
    pub batch_nonce: u64,
    pub src_node_id: [u8; 16],
    pub dst_node_id: [u8; 16],
    pub handoff_proof: [u8; HANDOFF_PROOF_LEN],
}

impl TreclaimBatchHdr {
    pub const LEN: usize = 96;
    /// `src_node_id || dst_node_id || batch_nonce_le`.
    pub const PROOF_INPUT_LEN: usize = 40;

    pub fn build_proof_input(&self) -> [u8; Self::PROOF_INPUT_LEN] {
        let mut buf = [0u8; Self::PROOF_INPUT_LEN];
        buf[0..16].copy_from_slice(&self.src_node_id);
        buf[16..32].copy_from_slice(&self.dst_node_id);
        buf[32..40].copy_from_slice(&self.batch_nonce.to_le_bytes());
        buf
    }

    /// `Keyed_BLAKE3(cap_token, "r9 live fid swap" || proof_input)`.
    pub fn compute_handoff_proof(&self, key: &[u8; BLAKE3_KEY_LEN]) -> [u8; HANDOFF_PROOF_LEN] {
        let mut hasher = Blake3::new_keyed(key);
        hasher.update(HANDOFF_PROOF_DOMAIN);
        hasher.update(&self.build_proof_input());
        hasher.finalize()
    }

    /// Constant-time verification of `handoff_proof`.
    pub fn verify_handoff_proof(&self, key: &[u8; BLAKE3_KEY_LEN]) -> Result<(), MigWireError> {
        let expected = self.compute_handoff_proof(key);
        let mut acc = 0u8;
        for (a, b) in expected.iter().zip(self.handoff_proof.iter()) {
            acc |= a ^ b;
        }
        if acc == 0 { Ok(()) } else { Err(MigWireError::HandoffProofMismatch) }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_TRECLAIM_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..14].copy_from_slice(&self.entry_count.to_le_bytes());
        out[16..24].copy_from_slice(&self.batch_nonce.to_le_bytes());
        out[32..48].copy_from_slice(&self.src_node_id);
        out[48..64].copy_from_slice(&self.dst_node_id);
        out[64..96].copy_from_slice(&self.handoff_proof);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_TRECLAIM_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[14..16])?;
        check_all_zero(&buf[24..32])?;

        let hdr = Self {
            flags: read_u16_le(buf, 10),
            entry_count: read_u16_le(buf, 12),
            batch_nonce: read_u64_le(buf, 16),
            src_node_id: read_arr(buf, 32),
            dst_node_id: read_arr(buf, 48),
            handoff_proof: read_arr(buf, 64),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !RECLAIM_FLAG_KNOWN_MASK) != 0
            || (self.flags & RECLAIM_FLAG_LIVE_SWAP) == 0
        {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if self.entry_count == 0 {
            return Err(MigWireError::EmptyReclaimBatch);
        }
        if self.entry_count > MAX_RECLAIM_BATCH {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.entry_count as u32,
                max: MAX_RECLAIM_BATCH as u32,
            });
        }
        if self.src_node_id == self.dst_node_id {
            return Err(MigWireError::SameSourceAndTargetNode);
        }
        Ok(())
    }
}

/// One 24-byte per-handle record inside `Treclaim(LIVE_SWAP)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ReclaimSwapEntry {
    pub fgrp_fd: u32,
    pub volatility: VolatilityClass,
    pub requested_lease_mode: u8,
    pub handle: StatefulHandle,
    pub expected_lease_gen: u64,
}

impl ReclaimSwapEntry {
    pub const LEN: usize = 24;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fgrp_fd.to_le_bytes());
        out[4] = self.volatility.as_byte();
        out[5] = self.requested_lease_mode;
        out[8..16].copy_from_slice(&self.handle.to_wire());
        out[16..24].copy_from_slice(&self.expected_lease_gen.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[6..8])?;

        let entry = Self {
            fgrp_fd: read_u32_le(buf, 0),
            volatility: VolatilityClass::from_byte(buf[4])?,
            requested_lease_mode: buf[5],
            handle: StatefulHandle::from_wire(&read_arr(buf, 8))?,
            expected_lease_gen: read_u64_le(buf, 16),
        };
        entry.validate()?;
        Ok(entry)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.volatility == VolatilityClass::Immutable {
            return Err(MigWireError::ImmutableHandleInLiveSwap);
        }
        if self.handle.r#gen == 0 {
            return Err(MigWireError::Wire("fid: a StatefulHandle's generation is zero (D-10)"));
        }
        if self.requested_lease_mode > 2 {
            return Err(MigWireError::UnknownFlags(self.requested_lease_mode as u32));
        }
        Ok(())
    }
}

/// Free-function form of [`TreclaimBatchHdr::compute_handoff_proof`].
pub fn compute_handoff_proof(
    hdr: &TreclaimBatchHdr,
    key: &[u8; BLAKE3_KEY_LEN],
) -> [u8; HANDOFF_PROOF_LEN] {
    hdr.compute_handoff_proof(key)
}

/// Free-function form of [`TreclaimBatchHdr::verify_handoff_proof`].
pub fn verify_handoff_proof(
    hdr: &TreclaimBatchHdr,
    key: &[u8; BLAKE3_KEY_LEN],
) -> Result<(), MigWireError> {
    hdr.verify_handoff_proof(key)
}

/// The 64-byte response header inside `Opcode::Rreclaim (137)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RreclaimBatchHdr {
    pub status: u16,
    pub committed_count: u16,
    pub first_failed_idx: u16,
    pub server_epoch: u16,
    pub batch_nonce: u64,
}

impl RreclaimBatchHdr {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_RRECLAIM_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.status.to_le_bytes());
        out[12..14].copy_from_slice(&self.committed_count.to_le_bytes());
        out[14..16].copy_from_slice(&self.first_failed_idx.to_le_bytes());
        out[16..18].copy_from_slice(&self.server_epoch.to_le_bytes());
        out[24..32].copy_from_slice(&self.batch_nonce.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_RRECLAIM_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[18..24])?;
        check_all_zero(&buf[32..64])?;

        let hdr = Self {
            status: read_u16_le(buf, 10),
            committed_count: read_u16_le(buf, 12),
            first_failed_idx: read_u16_le(buf, 14),
            server_epoch: read_u16_le(buf, 16),
            batch_nonce: read_u64_le(buf, 24),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.status > RECLAIM_STATUS_ABORTED_CONFLICT {
            return Err(MigWireError::UnknownFlags(self.status as u32));
        }
        if self.committed_count > MAX_RECLAIM_BATCH {
            return Err(MigWireError::UnknownFlags(self.committed_count as u32));
        }
        Ok(())
    }
}

/// One 24-byte per-handle result inside `Rreclaim (137)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ReclaimSwapResult {
    pub fgrp_fd: u32,
    pub granted_lease_mode: u8,
    pub active_handle: StatefulHandle,
    pub inherited_lease_gen: u64,
}

impl ReclaimSwapResult {
    pub const LEN: usize = 24;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fgrp_fd.to_le_bytes());
        out[4] = self.granted_lease_mode;
        out[8..16].copy_from_slice(&self.active_handle.to_wire());
        out[16..24].copy_from_slice(&self.inherited_lease_gen.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[5..8])?;

        let res = Self {
            fgrp_fd: read_u32_le(buf, 0),
            granted_lease_mode: buf[4],
            active_handle: StatefulHandle::from_wire(&read_arr(buf, 8))?,
            inherited_lease_gen: read_u64_le(buf, 16),
        };
        res.validate()?;
        Ok(res)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.granted_lease_mode > 2 {
            return Err(MigWireError::UnknownFlags(self.granted_lease_mode as u32));
        }
        if self.active_handle.r#gen == 0 {
            return Err(MigWireError::Wire("fid: a StatefulHandle's generation is zero (D-10)"));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Compile-time wire size assertions
// ---------------------------------------------------------------------------

const _: [(); 64] = [(); DirtyMapHeader::LEN];
const _: [(); 64] = [(); DirtySegmentDesc::LEN];
const _: [(); 16] = [(); RoaringContainerHdr::LEN];
const _: [(); 64] = [(); ProcSnapHeader::LEN];
const _: [(); 64] = [(); SnapFdRecord::LEN];
const _: () = assert!(16 + STATELESS_CAP_LEN <= 62, "the mount slot's high half sits at 62..64");
const _: [(); 64] = [(); GpuStateHeader::LEN];
const _: [(); 64] = [(); GpuResourceDesc::LEN];
const _: [(); 64] = [(); VenusReplayHeader::LEN];
const _: [(); 16] = [(); VenusReplayRecordHdr::LEN];
const _: [(); 64] = [(); VmStateHeader::LEN];
const _: [(); 96] = [(); TreclaimBatchHdr::LEN];
const _: [(); 24] = [(); ReclaimSwapEntry::LEN];
const _: [(); 64] = [(); RreclaimBatchHdr::LEN];
const _: [(); 24] = [(); ReclaimSwapResult::LEN];
const _: [(); 32] = [(); HANDOFF_PROOF_LEN];
