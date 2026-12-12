//! `#V` live-migration coordinator: `R9DIRTY1` pre-copy rounds, the frozen
//! final harvest, the `R9VMSNP1` vCPU snapshot and the VirtIO-MMIO queue
//! indices that move with the guest.
//!
//! The coordinator is generic over [`MigrationVm`], so a host test drives
//! two [`MockVmBackend`]s and a live VMM drives the real `#V` backend.  All
//! wire records are validated fail-closed before a destination is touched.

use std::collections::BTreeSet;
use std::fmt;

use crate::mem::{GuestMemory, MemError};
use crate::mmio::{MmioBus, MmioQueueState};
use crate::virtio::VirtioError;
use crate::vm_dev::{
    ARM64_RECORD_LEN, MockVmBackend, PAGE_SIZE, VcpuRegs, VmBackend, VmError, VmId, X86_RECORD_LEN,
};

pub const R9_DIRTY_MAGIC: [u8; 8] = *b"R9DIRTY1";
pub const R9_VMSNP_MAGIC: [u8; 8] = *b"R9VMSNP1";
pub const MIG_WIRE_VERSION: u16 = 1;

pub const DIRTY_HEADER_LEN: usize = 64;
pub const DIRTY_SEGMENT_LEN: usize = 64;
pub const ROARING_HEADER_LEN: usize = 16;
pub const VM_SNAPSHOT_HEADER_LEN: usize = 64;

pub const MAX_DIRTY_SEGMENTS: usize = 256;
pub const MAX_ROARING_STREAM_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_VM_VCPUS: u16 = 64;

pub const DIRTY_FLAG_FROZEN_FINAL: u16 = 1 << 0;
pub const DIRTY_FLAG_CLEARED_ON_READ: u16 = 1 << 1;
pub const DIRTY_FLAG_HAS_SHARED_SEG: u16 = 1 << 2;
const DIRTY_FLAG_KNOWN_MASK: u16 = 0x0007;

pub const SEG_FLAG_READ: u16 = 1 << 0;
pub const SEG_FLAG_WRITE: u16 = 1 << 1;
pub const SEG_FLAG_EXEC: u16 = 1 << 2;
pub const SEG_FLAG_SHARED: u16 = 1 << 3;
const SEG_FLAG_KNOWN_MASK: u16 = 0x001F;

pub const IRQCHIP_X86_LAPIC_IOAPIC: u16 = 1;
pub const IRQCHIP_AARCH64_VGICV3: u16 = 2;

const DIRTY_DOMAIN_VM_GUEST_PHYS: u8 = 2;

const ROARING_ARRAY: u8 = 1;
const ROARING_BITMAP: u8 = 2;
const ROARING_RUN: u8 = 3;

/// The architecture identifier that matches `port::migration_wire`.
#[repr(u16)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigArch {
    X86_64 = 1,
    Aarch64 = 2,
}

impl MigArch {
    const fn irqchip(self) -> u16 {
        match self {
            Self::X86_64 => IRQCHIP_X86_LAPIC_IOAPIC,
            Self::Aarch64 => IRQCHIP_AARCH64_VGICV3,
        }
    }

    fn from_u16(value: u16) -> Result<Self, WireError> {
        match value {
            1 => Ok(Self::X86_64),
            2 => Ok(Self::Aarch64),
            other => Err(WireError::UnsupportedArch(other)),
        }
    }
}

/// The architecture a register record describes.
pub const fn regs_arch(regs: &VcpuRegs) -> MigArch {
    match regs {
        VcpuRegs::X86(_) => MigArch::X86_64,
        VcpuRegs::Arm64(_) => MigArch::Aarch64,
    }
}

fn record_len(tag: u32) -> Option<usize> {
    match tag {
        1 => Some(X86_RECORD_LEN),
        2 => Some(ARM64_RECORD_LEN),
        _ => None,
    }
}

/// Every refusal the wire decoder reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    ShortStream,
    BadMagic,
    UnsupportedVersion(u16),
    UnsupportedArch(u16),
    InvalidDomain(u8),
    UnknownFlags(u32),
    NonZeroReserved,
    UnalignedLength(u32),
    CountExceedsCeiling,
    InvalidContainer,
    LengthMismatch,
    EmptySegment,
    OverlappingSegments,
    BadSnapshot(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::ShortStream => f.write_str("migration wire: short stream"),
            WireError::BadMagic => f.write_str("migration wire: bad magic"),
            WireError::UnsupportedVersion(v) => write!(f, "migration wire: version {v}"),
            WireError::UnsupportedArch(a) => write!(f, "migration wire: architecture {a}"),
            WireError::InvalidDomain(d) => write!(f, "migration wire: dirty domain {d}"),
            WireError::UnknownFlags(flags) => write!(f, "migration wire: flags {flags:#x}"),
            WireError::NonZeroReserved => f.write_str("migration wire: non-zero reserved byte"),
            WireError::UnalignedLength(len) => write!(f, "migration wire: unaligned length {len}"),
            WireError::CountExceedsCeiling => f.write_str("migration wire: count ceiling"),
            WireError::InvalidContainer => f.write_str("migration wire: invalid roaring container"),
            WireError::LengthMismatch => f.write_str("migration wire: length mismatch"),
            WireError::EmptySegment => f.write_str("migration wire: empty segment"),
            WireError::OverlappingSegments => f.write_str("migration wire: overlapping segments"),
            WireError::BadSnapshot(what) => write!(f, "migration wire: bad snapshot: {what}"),
        }
    }
}

impl std::error::Error for WireError {}

/// One `DirtySegmentDesc` from an `R9DIRTY1` stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireDirtySegment {
    pub base_page: u64,
    pub page_count: u64,
    pub flags: u16,
}

/// A decoded `R9DIRTY1` stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyMap {
    pub arch: MigArch,
    pub flags: u16,
    pub generation: u32,
    pub dirty_page_count: u64,
    pub segments: Vec<WireDirtySegment>,
    pub pages: BTreeSet<u64>,
}

/// A decoded `R9VMSNP1` stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmSnapshot {
    pub arch: MigArch,
    pub vcpu_count: u16,
    pub irqchip_kind: u16,
    pub guest_ram_pages: u64,
    pub tsc_or_cntvoff: u64,
    pub regs: Vec<VcpuRegs>,
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn read_u64(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(word)
}

fn all_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

fn align8(value: usize) -> Result<usize, WireError> {
    value.checked_add(7).map(|v| v & !7).ok_or(WireError::CountExceedsCeiling)
}

/// Encode a canonical `R9DIRTY1` stream from sorted dirty page indices.
pub fn encode_dirty_map(
    arch: MigArch,
    flags: u16,
    generation: u32,
    segments: &[WireDirtySegment],
    pages: &BTreeSet<u64>,
) -> Result<Vec<u8>, WireError> {
    if flags & !DIRTY_FLAG_KNOWN_MASK != 0 {
        return Err(WireError::UnknownFlags(u32::from(flags)));
    }
    if segments.len() > MAX_DIRTY_SEGMENTS {
        return Err(WireError::CountExceedsCeiling);
    }
    let mut previous_end = 0u64;
    for (index, segment) in segments.iter().enumerate() {
        if segment.page_count == 0 {
            return Err(WireError::EmptySegment);
        }
        if segment.flags & !SEG_FLAG_KNOWN_MASK != 0 {
            return Err(WireError::UnknownFlags(u32::from(segment.flags)));
        }
        let end =
            segment.base_page.checked_add(segment.page_count).ok_or(WireError::LengthMismatch)?;
        if index > 0 && segment.base_page < previous_end {
            return Err(WireError::OverlappingSegments);
        }
        previous_end = end;
    }

    let mut chunks: Vec<(u32, Vec<u16>)> = Vec::new();
    for &page in pages {
        let page = u32::try_from(page).map_err(|_| WireError::CountExceedsCeiling)?;
        let high = page >> 16;
        let low = (page & 0xFFFF) as u16;
        match chunks.last_mut() {
            Some((key, lows)) if *key == high => lows.push(low),
            _ => chunks.push((high, vec![low])),
        }
    }
    if chunks.len() > u16::MAX as usize {
        return Err(WireError::CountExceedsCeiling);
    }

    let mut roaring = Vec::new();
    for (high_key, lows) in &chunks {
        let card = lows.len();
        let card_minus_one = u16::try_from(card - 1).map_err(|_| WireError::CountExceedsCeiling)?;
        if card <= 4096 {
            roaring.extend_from_slice(&high_key.to_le_bytes());
            roaring.push(ROARING_ARRAY);
            roaring.push(0);
            roaring.extend_from_slice(&card_minus_one.to_le_bytes());
            roaring.extend_from_slice(&((card * 2) as u32).to_le_bytes());
            roaring.extend_from_slice(&[0u8; 4]);
            for low in lows {
                roaring.extend_from_slice(&low.to_le_bytes());
            }
            while roaring.len() & 0x7 != 0 {
                roaring.push(0);
            }
        } else {
            roaring.extend_from_slice(&high_key.to_le_bytes());
            roaring.push(ROARING_BITMAP);
            roaring.push(0);
            roaring.extend_from_slice(&card_minus_one.to_le_bytes());
            roaring.extend_from_slice(&8192u32.to_le_bytes());
            roaring.extend_from_slice(&[0u8; 4]);
            let start = roaring.len();
            roaring.resize(start + 8192, 0);
            for low in lows {
                let bit = *low as usize;
                roaring[start + (bit >> 3)] |= 1u8 << (bit & 7);
            }
        }
    }

    let roaring_len = u32::try_from(roaring.len()).map_err(|_| WireError::CountExceedsCeiling)?;
    let mut out =
        Vec::with_capacity(DIRTY_HEADER_LEN + segments.len() * DIRTY_SEGMENT_LEN + roaring.len());
    out.resize(DIRTY_HEADER_LEN + segments.len() * DIRTY_SEGMENT_LEN, 0);
    out[0..8].copy_from_slice(&R9_DIRTY_MAGIC);
    out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
    out[10..12].copy_from_slice(&(arch as u16).to_le_bytes());
    out[12] = DIRTY_DOMAIN_VM_GUEST_PHYS;
    out[14..16].copy_from_slice(&flags.to_le_bytes());
    out[16..20].copy_from_slice(&generation.to_le_bytes());
    out[20..24].copy_from_slice(&roaring_len.to_le_bytes());
    out[24..32].copy_from_slice(&(pages.len() as u64).to_le_bytes());
    out[36..38].copy_from_slice(&(segments.len() as u16).to_le_bytes());
    out[38..40].copy_from_slice(&(chunks.len() as u16).to_le_bytes());
    out[40..48].copy_from_slice(&1u64.to_le_bytes());
    for (index, segment) in segments.iter().enumerate() {
        let at = DIRTY_HEADER_LEN + index * DIRTY_SEGMENT_LEN;
        out[at..at + 8].copy_from_slice(&segment.base_page.to_le_bytes());
        out[at + 8..at + 16].copy_from_slice(&segment.page_count.to_le_bytes());
        out[at + 16..at + 18].copy_from_slice(&segment.flags.to_le_bytes());
        out[at + 18] = 0x80;
    }
    out.extend_from_slice(&roaring);
    Ok(out)
}

/// Decode and validate an `R9DIRTY1` stream.
pub fn decode_dirty_map(bytes: &[u8]) -> Result<DirtyMap, WireError> {
    if bytes.len() < DIRTY_HEADER_LEN {
        return Err(WireError::ShortStream);
    }
    if bytes[0..8] != R9_DIRTY_MAGIC {
        return Err(WireError::BadMagic);
    }
    let version = read_u16(bytes, 8);
    if version != MIG_WIRE_VERSION {
        return Err(WireError::UnsupportedVersion(version));
    }
    let arch = MigArch::from_u16(read_u16(bytes, 10))?;
    if bytes[12] != DIRTY_DOMAIN_VM_GUEST_PHYS {
        return Err(WireError::InvalidDomain(bytes[12]));
    }
    if bytes[13] != 0 || !all_zero(&bytes[48..64]) {
        return Err(WireError::NonZeroReserved);
    }
    let flags = read_u16(bytes, 14);
    if flags & !DIRTY_FLAG_KNOWN_MASK != 0 {
        return Err(WireError::UnknownFlags(u32::from(flags)));
    }
    let generation = read_u32(bytes, 16);
    let roaring_len = read_u32(bytes, 20) as usize;
    let dirty_page_count = read_u64(bytes, 24);
    let segment_count = read_u16(bytes, 36) as usize;
    let container_count = read_u16(bytes, 38) as usize;
    if roaring_len & 0x7 != 0 {
        return Err(WireError::UnalignedLength(roaring_len as u32));
    }
    if roaring_len > MAX_ROARING_STREAM_BYTES || segment_count > MAX_DIRTY_SEGMENTS {
        return Err(WireError::CountExceedsCeiling);
    }

    let seg_end = DIRTY_HEADER_LEN
        .checked_add(segment_count * DIRTY_SEGMENT_LEN)
        .ok_or(WireError::LengthMismatch)?;
    let end = seg_end.checked_add(roaring_len).ok_or(WireError::LengthMismatch)?;
    if bytes.len() < end {
        return Err(WireError::ShortStream);
    }
    let mut segments = Vec::with_capacity(segment_count);
    let mut previous_end = 0u64;
    for index in 0..segment_count {
        let at = DIRTY_HEADER_LEN + index * DIRTY_SEGMENT_LEN;
        let base_page = read_u64(bytes, at);
        let page_count = read_u64(bytes, at + 8);
        let seg_flags = read_u16(bytes, at + 16);
        if page_count == 0 {
            return Err(WireError::EmptySegment);
        }
        if seg_flags & !SEG_FLAG_KNOWN_MASK != 0 {
            return Err(WireError::UnknownFlags(u32::from(seg_flags)));
        }
        if bytes[at + 19..at + 32].iter().any(|&b| b != 0) {
            return Err(WireError::NonZeroReserved);
        }
        if bytes[at + 18] != 0x80 || !all_zero(&bytes[at + 32..at + 64]) {
            return Err(WireError::BadSnapshot("dirty segment"));
        }
        let segment_end = base_page.checked_add(page_count).ok_or(WireError::LengthMismatch)?;
        if index > 0 && base_page < previous_end {
            return Err(WireError::OverlappingSegments);
        }
        previous_end = segment_end;
        segments.push(WireDirtySegment { base_page, page_count, flags: seg_flags });
    }

    let mut pages = BTreeSet::new();
    let mut at = seg_end;
    let mut last_high_key: Option<u32> = None;
    for _ in 0..container_count {
        if at + ROARING_HEADER_LEN > end {
            return Err(WireError::ShortStream);
        }
        let high_key = read_u32(bytes, at);
        let kind = bytes[at + 4];
        if bytes[at + 5] != 0 || !all_zero(&bytes[at + 12..at + 16]) {
            return Err(WireError::NonZeroReserved);
        }
        let card = read_u16(bytes, at + 6) as usize + 1;
        let payload_len = read_u32(bytes, at + 8) as usize;
        if last_high_key.is_some_and(|last| high_key <= last) {
            return Err(WireError::InvalidContainer);
        }
        last_high_key = Some(high_key);
        at += ROARING_HEADER_LEN;
        let padded = align8(payload_len)?;
        if at + padded > end {
            return Err(WireError::ShortStream);
        }
        let payload = &bytes[at..at + payload_len];
        match kind {
            ROARING_ARRAY => {
                if card > 4096 || payload_len != card * 2 {
                    return Err(WireError::InvalidContainer);
                }
                let mut previous = 0u16;
                for (i, low) in payload.chunks_exact(2).enumerate() {
                    let low = u16::from_le_bytes([low[0], low[1]]);
                    if i > 0 && low <= previous {
                        return Err(WireError::InvalidContainer);
                    }
                    previous = low;
                    pages.insert((u64::from(high_key) << 16) | u64::from(low));
                }
            }
            ROARING_BITMAP => {
                if card <= 4096 || payload_len != 8192 {
                    return Err(WireError::InvalidContainer);
                }
                let mut bits = 0usize;
                for (i, byte) in payload.iter().enumerate() {
                    bits += byte.count_ones() as usize;
                    for bit in 0..8 {
                        if byte & (1 << bit) != 0 {
                            let low = (i * 8 + bit) as u64;
                            pages.insert((u64::from(high_key) << 16) | low);
                        }
                    }
                }
                if bits != card {
                    return Err(WireError::InvalidContainer);
                }
            }
            ROARING_RUN => {
                if payload_len == 0
                    || payload_len & 0x3 != 0
                    || payload_len > 8192
                    || payload_len / 4 > card
                {
                    return Err(WireError::InvalidContainer);
                }
                let mut previous_end: Option<u64> = None;
                for pair in payload.chunks_exact(4) {
                    let start = u16::from_le_bytes([pair[0], pair[1]]) as u64;
                    let len = u16::from_le_bytes([pair[2], pair[3]]) as u64;
                    let last = start + len;
                    if last > 0xFFFF || previous_end.is_some_and(|end| start <= end) {
                        return Err(WireError::InvalidContainer);
                    }
                    previous_end = Some(last);
                    for low in start..=last {
                        pages.insert((u64::from(high_key) << 16) | low);
                    }
                }
            }
            _ => return Err(WireError::InvalidContainer),
        }
        if !all_zero(&bytes[at + payload_len..at + padded]) {
            return Err(WireError::NonZeroReserved);
        }
        at += padded;
    }
    if at != end {
        return Err(WireError::LengthMismatch);
    }
    if pages.len() as u64 != dirty_page_count {
        return Err(WireError::LengthMismatch);
    }

    Ok(DirtyMap { arch, flags, generation, dirty_page_count, segments, pages })
}

/// Encode a canonical `R9VMSNP1` image.
pub fn encode_vm_snapshot(
    arch: MigArch,
    tsc_or_cntvoff: u64,
    guest_ram_pages: u64,
    regs: &[VcpuRegs],
) -> Result<Vec<u8>, WireError> {
    if regs.is_empty() || regs.len() > MAX_VM_VCPUS as usize {
        return Err(WireError::BadSnapshot("vcpu count"));
    }
    let mut blob = Vec::new();
    for record in regs {
        if regs_arch(record) != arch {
            return Err(WireError::BadSnapshot("register architecture"));
        }
        blob.extend_from_slice(&record.encode());
        while blob.len() & 0x7 != 0 {
            blob.push(0);
        }
    }
    let blob_len = u32::try_from(blob.len()).map_err(|_| WireError::CountExceedsCeiling)?;
    let mut out = Vec::with_capacity(VM_SNAPSHOT_HEADER_LEN + blob.len());
    out.resize(VM_SNAPSHOT_HEADER_LEN, 0);
    out[0..8].copy_from_slice(&R9_VMSNP_MAGIC);
    out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
    out[10..12].copy_from_slice(&(arch as u16).to_le_bytes());
    out[12..14].copy_from_slice(&(regs.len() as u16).to_le_bytes());
    out[14..16].copy_from_slice(&arch.irqchip().to_le_bytes());
    out[16..24].copy_from_slice(&guest_ram_pages.to_le_bytes());
    out[24..32].copy_from_slice(&tsc_or_cntvoff.to_le_bytes());
    out[32..36].copy_from_slice(&blob_len.to_le_bytes());
    out.extend_from_slice(&blob);
    Ok(out)
}

/// Decode and validate a `R9VMSNP1` image.
pub fn decode_vm_snapshot(bytes: &[u8]) -> Result<VmSnapshot, WireError> {
    if bytes.len() < VM_SNAPSHOT_HEADER_LEN {
        return Err(WireError::ShortStream);
    }
    if bytes[0..8] != R9_VMSNP_MAGIC {
        return Err(WireError::BadMagic);
    }
    let version = read_u16(bytes, 8);
    if version != MIG_WIRE_VERSION {
        return Err(WireError::UnsupportedVersion(version));
    }
    let arch = MigArch::from_u16(read_u16(bytes, 10))?;
    let vcpu_count = read_u16(bytes, 12);
    let irqchip_kind = read_u16(bytes, 14);
    if irqchip_kind != arch.irqchip() {
        return Err(WireError::UnsupportedArch(irqchip_kind));
    }
    if vcpu_count == 0 || vcpu_count > MAX_VM_VCPUS {
        return Err(WireError::BadSnapshot("vcpu count"));
    }
    if !all_zero(&bytes[40..64]) {
        return Err(WireError::NonZeroReserved);
    }
    let vcpu_blob_bytes = read_u32(bytes, 32) as usize;
    let irqchip_blob_bytes = read_u32(bytes, 36) as usize;
    if irqchip_blob_bytes != 0 {
        return Err(WireError::BadSnapshot("irqchip blob"));
    }
    if vcpu_blob_bytes & 0x7 != 0 || irqchip_blob_bytes & 0x7 != 0 {
        return Err(WireError::UnalignedLength(vcpu_blob_bytes as u32));
    }
    let end = VM_SNAPSHOT_HEADER_LEN
        .checked_add(vcpu_blob_bytes)
        .and_then(|n| n.checked_add(irqchip_blob_bytes))
        .ok_or(WireError::LengthMismatch)?;
    if bytes.len() != end {
        return Err(WireError::LengthMismatch);
    }

    let mut regs = Vec::with_capacity(vcpu_count as usize);
    let mut at = VM_SNAPSHOT_HEADER_LEN;
    for _ in 0..vcpu_count {
        if at + 4 > end {
            return Err(WireError::ShortStream);
        }
        let len = record_len(read_u32(bytes, at)).ok_or(WireError::BadSnapshot("record tag"))?;
        let stride = align8(len)?;
        if at + stride > end {
            return Err(WireError::ShortStream);
        }
        let record = VcpuRegs::decode(&bytes[at..at + len])
            .map_err(|_| WireError::BadSnapshot("register record"))?;
        if regs_arch(&record) != arch {
            return Err(WireError::BadSnapshot("register architecture"));
        }
        if !all_zero(&bytes[at + len..at + stride]) {
            return Err(WireError::NonZeroReserved);
        }
        regs.push(record);
        at += stride;
    }
    if at != end {
        return Err(WireError::LengthMismatch);
    }

    Ok(VmSnapshot {
        arch,
        vcpu_count,
        irqchip_kind,
        guest_ram_pages: read_u64(bytes, 16),
        tsc_or_cntvoff: read_u64(bytes, 24),
        regs,
    })
}

/// A backend that also exposes its guest address space to the copier.
pub trait MigrationVm: VmBackend {
    fn guest_memory(&self) -> &dyn GuestMemory;
    fn guest_memory_mut(&mut self) -> &mut dyn GuestMemory;
}

impl MigrationVm for MockVmBackend {
    fn guest_memory(&self) -> &dyn GuestMemory {
        self.memory()
    }

    fn guest_memory_mut(&mut self) -> &mut dyn GuestMemory {
        self.memory_mut()
    }
}

/// Every refusal the migration coordinator reports.
#[derive(Debug)]
pub enum MigError {
    Vm(VmError),
    Wire(WireError),
    Memory(MemError),
    Virtio(VirtioError),
    SizeMismatch,
    FrozenDuringPreCopy,
    FinalNotFrozen,
}

impl fmt::Display for MigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MigError::Vm(e) => write!(f, "migration: {e}"),
            MigError::Wire(e) => write!(f, "migration: {e}"),
            MigError::Memory(e) => write!(f, "migration: {e}"),
            MigError::Virtio(e) => write!(f, "migration: {e}"),
            MigError::SizeMismatch => f.write_str("migration: guest memory sizes differ"),
            MigError::FrozenDuringPreCopy => {
                f.write_str("migration: source froze before the final round")
            }
            MigError::FinalNotFrozen => f.write_str("migration: final dirty map is not frozen"),
        }
    }
}

impl std::error::Error for MigError {}

impl From<VmError> for MigError {
    fn from(value: VmError) -> Self {
        MigError::Vm(value)
    }
}

impl From<WireError> for MigError {
    fn from(value: WireError) -> Self {
        MigError::Wire(value)
    }
}

impl From<MemError> for MigError {
    fn from(value: MemError) -> Self {
        MigError::Memory(value)
    }
}

impl From<VirtioError> for MigError {
    fn from(value: VirtioError) -> Self {
        MigError::Virtio(value)
    }
}

/// What one migration moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    pub pre_copy_rounds: usize,
    pub pages_copied: u64,
    pub bytes_copied: u64,
    pub final_dirty_pages: u64,
    pub vcpu_count: u16,
    pub queue_count: usize,
    pub paused_guest_clock: u64,
}

/// The iterative pre-copy coordinator.
#[derive(Clone, Copy, Debug)]
pub struct R9slMigrator {
    pub max_rounds: usize,
    pub min_dirty_pages: u64,
}

impl Default for R9slMigrator {
    fn default() -> Self {
        Self { max_rounds: 8, min_dirty_pages: 64 }
    }
}

impl R9slMigrator {
    pub fn new(max_rounds: usize, min_dirty_pages: u64) -> Self {
        Self { max_rounds: max_rounds.max(1), min_dirty_pages }
    }

    /// Migrate `src` into a fresh `dst`: base pass, dirty pre-copy rounds,
    /// quiesce, frozen final delta, `R9VMSNP1`, then VirtIO queue indices.
    pub fn migrate<S: MigrationVm, D: MigrationVm>(
        &mut self,
        src: &mut S,
        src_id: VmId,
        src_bus: &MmioBus,
        dst: &mut D,
        dst_id: VmId,
        dst_bus: &mut MmioBus,
    ) -> Result<MigrationReport, MigError> {
        if src.guest_memory().size() != dst.guest_memory().size() {
            return Err(MigError::SizeMismatch);
        }
        let page_count = src.guest_memory().size().div_ceil(PAGE_SIZE);

        src.set_dirty_log(src_id, true)?;
        let mut page = vec![0u8; PAGE_SIZE as usize];
        let mut pages_copied = 0u64;
        for index in 0..page_count {
            let gpa = index * PAGE_SIZE;
            src.guest_memory().read_bytes(gpa, &mut page)?;
            dst.guest_memory_mut().write_bytes(gpa, &page)?;
            pages_copied += 1;
        }

        let mut pre_copy_rounds = 0usize;
        loop {
            let map = decode_dirty_map(&src.read_dirty(src_id)?)?;
            if map.flags & DIRTY_FLAG_FROZEN_FINAL != 0 {
                return Err(MigError::FrozenDuringPreCopy);
            }
            pre_copy_rounds += 1;
            let dirty = map.pages.len() as u64;
            for &dirty_page in &map.pages {
                let gpa = dirty_page * PAGE_SIZE;
                src.guest_memory().read_bytes(gpa, &mut page)?;
                dst.guest_memory_mut().write_bytes(gpa, &page)?;
                pages_copied += 1;
            }
            if dirty == 0 || dirty <= self.min_dirty_pages || pre_copy_rounds >= self.max_rounds {
                break;
            }
        }

        src.quiesce(src_id)?;
        let final_map = decode_dirty_map(&src.read_dirty(src_id)?)?;
        if final_map.flags & DIRTY_FLAG_FROZEN_FINAL == 0 {
            return Err(MigError::FinalNotFrozen);
        }
        let final_dirty_pages = final_map.pages.len() as u64;
        for &dirty_page in &final_map.pages {
            let gpa = dirty_page * PAGE_SIZE;
            src.guest_memory().read_bytes(gpa, &mut page)?;
            dst.guest_memory_mut().write_bytes(gpa, &page)?;
            pages_copied += 1;
        }

        let snap_bytes = src.read_snap(src_id)?;
        let snap = decode_vm_snapshot(&snap_bytes)?;
        let queues: Vec<MmioQueueState> = src_bus.queue_snapshot();

        dst.quiesce(dst_id)?;
        dst.write_snap(dst_id, &snap_bytes)?;
        dst_bus.restore_queue_snapshot(&queues)?;
        dst.resume(dst_id)?;

        Ok(MigrationReport {
            pre_copy_rounds,
            pages_copied,
            bytes_copied: pages_copied * PAGE_SIZE,
            final_dirty_pages,
            vcpu_count: snap.vcpu_count,
            queue_count: queues.len(),
            paused_guest_clock: snap.tsc_or_cntvoff,
        })
    }
}
