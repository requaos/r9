//! Portable `#p` migration core (ADR-008 Rev 2).
//!
//! [`ProcMigHooks`] is the one safe seam between this module and an
//! architecture: the arch side arms PTE dirty tracking, parks the `RFMEM`
//! thread group at a clean kernel boundary, runs the synchronous per-`Mm`
//! SMP TLB shootdown, and lends the frozen register/stack image.  Nothing
//! here touches a page table, an IPI or a raw `Ureg`.
//!
//! Stream layout in `migration_wire` record order:
//!
//! * `/proc/<pid>/dirty` — [`DirtyMapHeader`] (`R9DIRTY1`),
//!   [`DirtySegmentDesc`]`[segment_count]`, then 8-byte-padded
//!   [`RoaringContainerHdr`] records over `vpage = vaddr >> 12`;
//! * `/proc/<pid>/snap` — [`ProcSnapHeader`] (`R9PSNAP1`),
//!   [`ProcSnapThread`] records, [`SnapFdRecord`]`[fd_count]`, then
//!   [`NsMountEntry`] records.
//!
//! Either `PROC_SEC_PRIVATE` or `PROC_SEC_NOSWAP` rejects both streams
//! before encoding. A snapshot also requires a frozen process and unique
//! thread slots, fd numbers and mount slots.

#![no_std]
#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]
#![allow(unused_attributes)]

extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

use ds::roaring::ARRAY_MAX;

use crate::Result;
use crate::mcslock::{Lock, LockNode};
use crate::principal::Principal;
use crate::migration_wire::{
    PSNAP_WIRE_V3,
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG, DirtyDomain,
    DirtyMapHeader, DirtySegmentDesc, MAX_ROARING_STREAM_BYTES, MAX_SNAP_BYTES, MAX_SNAP_FDS, MAX_SNAP_NS_MOUNTS,
    MAX_SNAP_THREADS, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, ProcSnapHeader,
    RoaringContainerHdr, RoaringContainerKind, SEG_FLAG_SHARED, SEG_FLAG_VENTI_BACKED,
    SnapFdRecord, validate_dirty_segment_set,
};

/// The clean refusal when no architecture has registered migration hooks.
pub const MIG_NOT_SUPPORTED: &str = "devproc: migration not supported";

/// The factotum guard: a private or non-swappable process is never migrated.
pub const NON_MIGRATABLE: &str = "devproc: non-migratable process (private/noswap)";

/// The snapshot's quiescence requirement.
pub const SNAP_NOT_FROZEN: &str = "devproc: process must be frozen before snap";

// ---------------------------------------------------------------------------
// The safe architecture seam
// ---------------------------------------------------------------------------

/// The per-process dirty harvest an arch returns after its PTE walk and
/// synchronous SMP TLB shootdown completed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcDirtyData {
    pub arch: MigArch,
    /// Whether the whole `RFMEM` thread group is parked (`Frozen`).
    pub frozen: bool,
    /// Whether the harvest cleared hardware dirty state (`clear == true`).
    pub cleared: bool,
    pub generation: u32,
    pub mm_epoch: u64,
    pub proc_sec_flags: u32,
    pub segments: Vec<DirtySegmentDesc>,
    /// Dirty 4 KiB virtual page indices (`vaddr >> 12`), in any order.
    pub dirty_vpages: Vec<u64>,
}

/// One thread's frozen architectural image.  `regs` is the arch-side
/// `Ureg` + FPU/TLS blob; `stack` is whatever stack slice the arch chose to
/// carry in the snapshot.  Both are opaque here and only length-checked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcSnapThread {
    pub slot: u32,
    pub regs: Vec<u8>,
    pub stack: Vec<u8>,
}

impl ProcSnapThread {
    /// `slot[4] regs_len[4] stack_len[4] reserved[4]`, then the two payloads
    /// each padded with zeros to an 8-byte boundary.
    pub const HDR_LEN: usize = 16;

    pub fn wire_len(&self) -> usize {
        Self::HDR_LEN + padded(self.regs.len()) + padded(self.stack.len())
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let regs_len =
            u32::try_from(self.regs.len()).map_err(|_| "proc_mig: thread register blob too big")?;
        let stack_len =
            u32::try_from(self.stack.len()).map_err(|_| "proc_mig: thread stack blob too big")?;

        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 4].copy_from_slice(&self.slot.to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&regs_len.to_le_bytes());
        out[start + 8..start + 12].copy_from_slice(&stack_len.to_le_bytes());
        push_padded(out, &self.regs);
        push_padded(out, &self.stack);
        Ok(())
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < Self::HDR_LEN {
            return Err("proc_mig: truncated thread record");
        }
        if buf[12..16].iter().any(|&b| b != 0) {
            return Err("proc_mig: malformed thread record");
        }
        let slot = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let regs_len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
        let stack_len = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;

        let regs_start = Self::HDR_LEN;
        let regs_end =
            regs_start.checked_add(regs_len).ok_or("proc_mig: malformed thread record")?;
        let stack_start =
            regs_end.checked_add(pad8(regs_len)).ok_or("proc_mig: malformed thread record")?;
        let stack_end =
            stack_start.checked_add(stack_len).ok_or("proc_mig: malformed thread record")?;
        let end =
            stack_end.checked_add(pad8(stack_len)).ok_or("proc_mig: malformed thread record")?;
        if buf.len() < end {
            return Err("proc_mig: truncated thread record");
        }
        if buf[regs_end..stack_start].iter().any(|&b| b != 0)
            || buf[stack_end..end].iter().any(|&b| b != 0)
        {
            return Err("proc_mig: nonzero thread-record padding");
        }

        Ok(Self {
            slot,
            regs: buf[regs_start..regs_end].to_vec(),
            stack: buf[stack_start..stack_end].to_vec(),
        })
    }
}

/// One mount-namespace entry: the `mount_slot` a [`SnapFdRecord`] names, the
/// canonical spec (server/device path) and the mount point.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NsMountEntry {
    pub mount_slot: u32,
    /// Reserved for mount flags; zero until a flag is defined.
    pub flags: u16,
    pub spec: Vec<u8>,
    pub mount_point: Vec<u8>,
}

impl NsMountEntry {
    /// `slot_lo[2] flags[2] spec_len[4] point_len[4] slot_hi[2] reserved[2]`,
    /// then the two payloads each padded with zeros to an 8-byte boundary
    /// (`slot_hi` was reserved zero in wire v1).
    pub const HDR_LEN: usize = 16;

    pub fn wire_len(&self) -> usize {
        Self::HDR_LEN + padded(self.spec.len()) + padded(self.mount_point.len())
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        if self.flags != 0 {
            return Err("proc_mig: unknown mount-namespace flags");
        }
        if self.spec.is_empty() || self.mount_point.is_empty() {
            return Err("proc_mig: empty mount-namespace entry");
        }
        let spec_len =
            u32::try_from(self.spec.len()).map_err(|_| "proc_mig: mount spec too big")?;
        let point_len =
            u32::try_from(self.mount_point.len()).map_err(|_| "proc_mig: mount point too big")?;

        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 2].copy_from_slice(&(self.mount_slot as u16).to_le_bytes());
        out[start + 2..start + 4].copy_from_slice(&self.flags.to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&spec_len.to_le_bytes());
        out[start + 8..start + 12].copy_from_slice(&point_len.to_le_bytes());
        out[start + 12..start + 14].copy_from_slice(&((self.mount_slot >> 16) as u16).to_le_bytes());
        push_padded(out, &self.spec);
        push_padded(out, &self.mount_point);
        Ok(())
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < Self::HDR_LEN {
            return Err("proc_mig: truncated mount record");
        }
        if buf[14..16].iter().any(|&b| b != 0) {
            return Err("proc_mig: malformed mount record");
        }
        let mount_slot = u16::from_le_bytes(buf[0..2].try_into().unwrap()) as u32
            | (u16::from_le_bytes(buf[12..14].try_into().unwrap()) as u32) << 16;
        let flags = u16::from_le_bytes(buf[2..4].try_into().unwrap());
        if flags != 0 {
            return Err("proc_mig: unknown mount-namespace flags");
        }
        let spec_len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
        let point_len = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        if spec_len == 0 || point_len == 0 {
            return Err("proc_mig: empty mount-namespace entry");
        }

        let spec_start = Self::HDR_LEN;
        let spec_end =
            spec_start.checked_add(spec_len).ok_or("proc_mig: malformed mount record")?;
        let point_start =
            spec_end.checked_add(pad8(spec_len)).ok_or("proc_mig: malformed mount record")?;
        let point_end =
            point_start.checked_add(point_len).ok_or("proc_mig: malformed mount record")?;
        let end =
            point_end.checked_add(pad8(point_len)).ok_or("proc_mig: malformed mount record")?;
        if buf.len() < end {
            return Err("proc_mig: truncated mount record");
        }
        if buf[spec_end..point_start].iter().any(|&b| b != 0)
            || buf[point_end..end].iter().any(|&b| b != 0)
        {
            return Err("proc_mig: nonzero mount-record padding");
        }

        Ok(Self {
            mount_slot,
            flags,
            spec: buf[spec_start..spec_end].to_vec(),
            mount_point: buf[point_start..point_end].to_vec(),
        })
    }
}

/// The per-process snapshot an arch returns for a frozen process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcSnapData {
    pub arch: MigArch,
    pub pid: u32,
    pub sec_flags: u32,
    /// Whether the whole `RFMEM` thread group is parked (`Frozen`).
    pub frozen: bool,
    pub threads: Vec<ProcSnapThread>,
    pub fds: Vec<SnapFdRecord>,
    pub ns_mounts: Vec<NsMountEntry>,
}

/// The architecture-side migration seam.  Same dependency inversion as
/// `devproc::ProcHooks`: `port/` holds no page-table or IPI knowledge.
///
/// Every method must refuse a process with either `PROC_SEC_PRIVATE` or
/// `PROC_SEC_NOSWAP` before touching page tables, and the
/// dirty harvest MUST NOT return until every CPU in the address space's
/// `active_cpus_mask` acknowledged the synchronous TLB shootdown.
pub trait ProcMigHooks: Sync {
    /// Arm or disarm hardware dirty tracking across the process's mutable
    /// segments (`dirtylog on|off`).
    fn set_dirty_tracking(&self, pid: u64, enabled: bool) -> Result<()>;

    /// Park every `RFMEM` sibling at a clean kernel boundary.
    fn freeze_group(&self, pid: u64) -> Result<()>;

    /// Wake every parked sibling (abort/rollback).
    fn thaw_group(&self, pid: u64) -> Result<()>;

    /// Harvest hardware dirty state (clearing it when `clear`), with the
    /// synchronous SMP TLB shootdown completed before returning.
    fn harvest_dirty_mm(&self, pid: u64, clear: bool) -> Result<ProcDirtyData>;

    /// Capture a frozen process's threads, open FDs and mounts.
    fn capture_proc_snap(&self, pid: u64) -> Result<ProcSnapData>;
}

/// The one-time hook registration (the `devproc::set_proc_hooks` idiom).
static HOOKS: Lock<Option<&'static dyn ProcMigHooks>> = Lock::new("proc-mig", None);

/// Register the arch-side migration hooks.  Called once at boot; a second
/// registration is a boot bug.
pub fn set_hooks(hooks: &'static dyn ProcMigHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "proc_mig: hooks registered twice");
    *guard = Some(hooks);
}

/// The registered hooks, or `None` when the running kernel does not offer
/// migration (host builds and configs without an arch backend).
pub fn hooks() -> Option<&'static dyn ProcMigHooks> {
    let node = LockNode::new();
    *HOOKS.lock(&node)
}

/// Whether an arch backend registered migration support.
pub fn is_supported() -> bool {
    hooks().is_some()
}

// ---------------------------------------------------------------------------
// `/proc/<pid>/dirty`
// ---------------------------------------------------------------------------

/// Build the `EXT_OBINARY` `/proc/<pid>/dirty` stream.
///
/// The segment table is validated as the canonical sorted, non-overlapping
/// set; every dirty page must fall inside a mutable segment (a page in a
/// `SEG_FLAG_VENTI_BACKED` immutable segment is a hard error — those
/// transfer by score, never by page).  Dirty VPNs are deduplicated in a
/// sorted set and packed as Array containers up to 4096 entries and
/// 8192-byte Bitmap containers above, each 8-byte padded.
pub fn encode_proc_dirty(data: &ProcDirtyData) -> Result<Vec<u8>> {
    if (data.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
        return Err(NON_MIGRATABLE);
    }
    validate_dirty_segment_set(&data.segments)
        .map_err(|_| "proc_mig: invalid dirty segment table")?;

    // r9's user address space uses 47-bit VAs, so a page index is wider
    // than the u32 a Roaring bitmap holds.  The wire container key is
    // `vpage >> 16` in a u32, which carries every page inside the 48-bit
    // page range (60-bit VA); the set keeps the full page index.
    let mut pages = BTreeSet::new();
    for &vpage in &data.dirty_vpages {
        let _ = u32::try_from(vpage >> 16)
            .map_err(|_| "proc_mig: dirty page outside the 48-bit page range")?;
        let seg = segment_at(&data.segments, vpage)
            .ok_or("proc_mig: dirty page outside the segment table")?;
        if (seg.seg_flags & SEG_FLAG_VENTI_BACKED) != 0 {
            return Err("proc_mig: dirty page in an immutable Venti segment");
        }
        pages.insert(vpage);
    }

    let mut roaring = Vec::new();
    let mut container_count: u16 = 0;
    let mut chunk: Option<(u32, Vec<u16>)> = None;
    for &v in pages.iter() {
        let high_key = (v >> 16) as u32;
        let low = (v & 0xFFFF) as u16;
        match &mut chunk {
            Some((hk, lows)) if *hk == high_key => lows.push(low),
            _ => {
                if let Some((hk, lows)) = chunk.take() {
                    encode_container(&mut roaring, hk, &lows)?;
                    container_count = container_count
                        .checked_add(1)
                        .ok_or("proc_mig: too many Roaring containers")?;
                }
                chunk = Some((high_key, vec![low]));
            }
        }
    }
    if let Some((hk, lows)) = chunk {
        encode_container(&mut roaring, hk, &lows)?;
        container_count =
            container_count.checked_add(1).ok_or("proc_mig: too many Roaring containers")?;
    }
    if roaring.len() > MAX_ROARING_STREAM_BYTES as usize {
        return Err("proc_mig: Roaring stream exceeds its wire ceiling");
    }
    let roaring_byte_len =
        u32::try_from(roaring.len()).map_err(|_| "proc_mig: Roaring stream too long")?;

    let mut flags = 0u16;
    if data.frozen {
        flags |= DIRTY_FLAG_FROZEN_FINAL;
    }
    if data.cleared {
        flags |= DIRTY_FLAG_CLEARED_ON_READ;
    }
    if data.segments.iter().any(|s| (s.seg_flags & SEG_FLAG_SHARED) != 0) {
        flags |= DIRTY_FLAG_HAS_SHARED_SEG;
    }

    let hdr = DirtyMapHeader {
        arch: data.arch,
        domain: DirtyDomain::ProcessMm,
        flags,
        generation: data.generation,
        dirty_page_count: pages.len() as u64,
        roaring_byte_len,
        proc_sec_flags: data.proc_sec_flags,
        mm_epoch: data.mm_epoch,
        segment_count: data.segments.len() as u16,
        container_count,
    };

    let mut blob = vec![0u8; DirtyMapHeader::LEN + data.segments.len() * DirtySegmentDesc::LEN];
    hdr.encode(&mut blob[..DirtyMapHeader::LEN]).map_err(|_| "proc_mig: invalid dirty header")?;
    for (i, seg) in data.segments.iter().enumerate() {
        let off = DirtyMapHeader::LEN + i * DirtySegmentDesc::LEN;
        seg.encode(&mut blob[off..off + DirtySegmentDesc::LEN])
            .map_err(|_| "proc_mig: invalid dirty segment")?;
    }
    blob.extend_from_slice(&roaring);
    Ok(blob)
}

fn segment_at(segments: &[DirtySegmentDesc], vpage: u64) -> Option<&DirtySegmentDesc> {
    let at = segments.partition_point(|s| s.base_page.saturating_add(s.page_count) <= vpage);
    let seg = segments.get(at)?;
    (vpage >= seg.base_page && vpage - seg.base_page < seg.page_count).then_some(seg)
}

fn encode_container(out: &mut Vec<u8>, high_key: u32, lows: &[u16]) -> Result<()> {
    if lows.is_empty() {
        return Err("proc_mig: empty Roaring container");
    }
    let cardinality_minus_one =
        u16::try_from(lows.len() - 1).map_err(|_| "proc_mig: Roaring container too big")?;
    let kind = if lows.len() <= ARRAY_MAX {
        RoaringContainerKind::Array
    } else {
        RoaringContainerKind::Bitmap
    };
    let payload_byte_len = match kind {
        RoaringContainerKind::Array => (lows.len() * 2) as u32,
        _ => 8192,
    };
    let hdr = RoaringContainerHdr { high_key, kind, cardinality_minus_one, payload_byte_len };
    let mut hdr_bytes = [0u8; RoaringContainerHdr::LEN];
    hdr.encode(&mut hdr_bytes).map_err(|_| "proc_mig: invalid Roaring container")?;
    out.extend_from_slice(&hdr_bytes);

    if kind == RoaringContainerKind::Array {
        for &low in lows {
            out.extend_from_slice(&low.to_le_bytes());
        }
    } else {
        let start = out.len();
        out.resize(start + 8192, 0);
        let bmap = &mut out[start..start + 8192];
        for &low in lows {
            bmap[(low as usize) >> 3] |= 1u8 << ((low as usize) & 7);
        }
    }
    while (out.len() & 7) != 0 {
        out.push(0);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `/proc/<pid>/snap`
// ---------------------------------------------------------------------------

/// Build the `EXT_OBINARY` `/proc/<pid>/snap` stream.
///
/// Fails closed before any record is built for a private/non-swappable
/// process (`factotum`) and for a process that is not frozen.
pub fn encode_proc_snap(data: &ProcSnapData) -> Result<Vec<u8>> {
    encode_proc_snap_as(data, crate::migration_wire::PSNAP_WIRE_VERSION)
}

/// [`encode_proc_snap`] as header `version`; a v1 stream (for an older
/// peer) refuses counts and mount slots past u16.
pub fn encode_proc_snap_as(data: &ProcSnapData, version: u16) -> Result<Vec<u8>> {
    encode_identified(data, version, None)
}

pub(crate) fn encode_identified(data: &ProcSnapData, version: u16, principal: Option<Principal>) -> Result<Vec<u8>> {
    if principal.is_some() != (version == PSNAP_WIRE_V3) {
        return Err("proc_mig: snapshot v3 requires a session; older formats forbid it");
    }
    let identity = principal.map(crate::principal::snapshot_block).transpose()?;
    if version == crate::migration_wire::PSNAP_WIRE_V1
        && (data.ns_mounts.iter().any(|m| m.mount_slot > u16::MAX as u32)
            || data.fds.iter().any(|f| f.mount_slot > u16::MAX as u32))
    {
        return Err("proc_mig: a mount slot past u16 needs snapshot wire v2");
    }
    if (data.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
        return Err(NON_MIGRATABLE);
    }
    if !data.frozen {
        return Err(SNAP_NOT_FROZEN);
    }
    if data.pid == 0 {
        return Err("proc_mig: invalid snapshot pid");
    }
    if data.threads.is_empty() || data.threads.len() > MAX_SNAP_THREADS as usize {
        return Err("proc_mig: invalid snapshot thread count");
    }
    if data.fds.len() > MAX_SNAP_FDS as usize {
        return Err("proc_mig: invalid snapshot fd count");
    }
    if data.ns_mounts.len() > MAX_SNAP_NS_MOUNTS as usize {
        return Err("proc_mig: invalid snapshot mount count");
    }

    let mut thread_slots = BTreeSet::new();
    let mut ureg_blob = Vec::new();
    for thread in &data.threads {
        if !thread_slots.insert(thread.slot) {
            return Err("proc_mig: duplicate snapshot thread slot");
        }
        thread.encode(&mut ureg_blob)?;
    }

    let mut ns_blob = Vec::new();
    let mut mount_slots = BTreeSet::new();
    for mount in &data.ns_mounts {
        if !mount_slots.insert(mount.mount_slot) {
            return Err("proc_mig: duplicate mount slot");
        }
        mount.encode(&mut ns_blob)?;
    }

    let mut fd_records = Vec::with_capacity(data.fds.len() * SnapFdRecord::LEN);
    let mut fd_numbers = BTreeSet::new();
    for fd in &data.fds {
        if !fd_numbers.insert(fd.fd) {
            return Err("proc_mig: duplicate snapshot fd");
        }
        let start = fd_records.len();
        fd_records.resize(start + SnapFdRecord::LEN, 0);
        fd.encode(&mut fd_records[start..]).map_err(|_| "proc_mig: invalid snapshot fd record")?;
    }

    let hdr = ProcSnapHeader {
        arch: data.arch,
        proc_sec_flags: data.sec_flags,
        pid: data.pid,
        thread_count: data.threads.len() as u16,
        fd_count: data.fds.len() as u32,
        ns_mount_count: data.ns_mounts.len() as u32,
        ureg_blob_bytes: u32::try_from(ureg_blob.len())
            .map_err(|_| "proc_mig: thread blob too big")?,
        ns_blob_bytes: u32::try_from(ns_blob.len())
            .map_err(|_| "proc_mig: namespace blob too big")?,
    };

    let mut out = vec![0u8; ProcSnapHeader::LEN];
    let size = identity.as_ref().map_or(0, |block| block.len());
    if hdr.stream_len() + size as u64 > u64::from(MAX_SNAP_BYTES) { return Err(ESNAPTOOBIG); }
    hdr.encode_envelope(&mut out[..ProcSnapHeader::LEN], version, size as u32)
        .map_err(|_| "proc_mig: invalid snapshot header")?;
    out.extend_from_slice(&ureg_blob);
    out.extend_from_slice(&fd_records);
    out.extend_from_slice(&ns_blob);
    if let Some(block) = identity {
        out.extend_from_slice(&block);
    }
    if out.len() > MAX_SNAP_BYTES as usize {
        return Err(ESNAPTOOBIG);
    }
    Ok(out)
}

/// Check envelope framing, not thread/fd/namespace semantics or provenance.
pub fn snapshot_principal(stream: &[u8]) -> Result<Option<Principal>> {
    snapshot_login(stream)?.map(|bytes| crypto::identity::login::ParsedLogin::decode(bytes)
        .map(|decoded| decoded.login).map_err(|_| "proc_mig: invalid login block")).transpose()
}

pub fn snapshot_login(stream: &[u8]) -> Result<Option<&[u8]>> {
    let (header, _, len) = ProcSnapHeader::decode_envelope(stream)
        .map_err(|_| "proc_mig: invalid snapshot header")?;
    let total = header.stream_len() + u64::from(len);
    if total > u64::from(MAX_SNAP_BYTES) {
        return Err(ESNAPTOOBIG);
    }
    if total != stream.len() as u64 || header.pid == 0 {
        return Err("proc_mig: invalid snapshot envelope");
    }
    if len == 0 {
        return Ok(None);
    }
    Ok(Some(&stream[header.stream_len() as usize..]))
}

/// A snapshot too long for the one write a target installs it from.
pub const ESNAPTOOBIG: &str = "proc_mig: snapshot over 1048552 bytes, one 1 MiB 9P write";
const _: () = assert!(MAX_SNAP_BYTES == 1_048_552, "ESNAPTOOBIG names the limit");

// ---------------------------------------------------------------------------
// 8-byte padding
// ---------------------------------------------------------------------------

#[inline]
const fn pad8(n: usize) -> usize {
    (8 - (n & 7)) & 7
}

#[inline]
const fn padded(n: usize) -> usize {
    n + pad8(n)
}

fn push_padded(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
    out.resize(out.len() + pad8(bytes.len()), 0);
}
