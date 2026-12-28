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
//! * `/proc/<pid>/snap` — [`ProcSnapHeader`] (`R9PSNAP\0`),
//!   [`ProcSnapThread`] records, [`SnapFdRecord`]`[fd_count]`, then
//!   [`NsMountEntry`] records and one mandatory trailing canonical `R9LOGIN\0`
//!   identity block.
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
use crate::ras::{RasEvent, RasEventKind, RasSeverity};
use crate::migration_wire::{
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG, DirtyDomain,
    DirtyMapHeader, DirtySegmentDesc, MAX_DIRTY_SEGMENTS, MAX_ROARING_STREAM_BYTES, MAX_SNAP_BYTES,
    MAX_SNAP_FDS, MAX_SNAP_NS_MOUNTS, MAX_SNAP_THREADS, MigArch, MigWireError,
    PSNAP_MAX_IDENTITY_BYTES, PSNAP_MIN_IDENTITY_BYTES, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE,
    ProcSnapHeader, RoaringContainerHdr, RoaringContainerKind, SEG_FLAG_SHARED,
    SEG_FLAG_VENTI_BACKED, SnapFdRecord, validate_dirty_segment_set,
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

pub const NS_FLAG_ORDER_MASK: u16 = 0x0003;
pub const NS_FLAG_MCREATE: u16 = 0x0004;
pub const NS_FLAG_MCACHE: u16 = 0x0010;
pub const NS_FLAG_MESH_SOFT: u16 = 0x0020;
pub const NS_FLAG_KIND_SHIFT: u8 = 8;
pub const NS_FLAG_KIND_MASK: u16 = 0x0300;
pub const NS_FLAG_KNOWN_MASK: u16 = 0x0337;

fn validate_ns_flags(flags: u16) -> Result<()> {
    if (flags & !NS_FLAG_KNOWN_MASK) != 0
        || ((flags & NS_FLAG_KIND_MASK) >> NS_FLAG_KIND_SHIFT) > 2
    {
        return Err("proc_mig: unknown mount-namespace flags");
    }
    Ok(())
}

/// One mount-namespace entry: the `mount_slot` a [`SnapFdRecord`] names, the
/// canonical spec (server/device path) and the mount point.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NsMountEntry {
    pub mount_slot: u32,
    /// Order, mount and replay-kind flags (`NS_FLAG_KNOWN_MASK`).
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
        validate_ns_flags(self.flags)?;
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
        validate_ns_flags(flags)?;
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

pub const R9_SEGMENTS_MAGIC: [u8; 8] = *b"R9SEGS01";
pub const R9_PROC_EXT_MAGIC: [u8; 8] = *b"R9PEXT01";
pub const SEGMENTS_WIRE_VERSION: u16 = 1;
pub const PROC_EXT_WIRE_VERSION: u16 = 1;

pub const THREAD_FLAG_RFSTACK: u32 = 1;
pub const THREAD_FLAG_NOTIFIED: u32 = 2;
pub const THREAD_FLAG_HAS_NOTIFY_HANDLER: u32 = 4;
pub const THREAD_FLAG_KNOWN_MASK: u32 = 0x0007;
pub const TOS_PAGE_BYTES: usize = 4096;

pub const FD_FLAG_CEXEC: u16 = 1;
pub const FD_FLAG_RCLOSE: u16 = 2;
pub const FD_FLAG_UNTRUSTED_WIRE: u16 = 4;
pub const FD_FLAG_SHARED_FGRP: u16 = 8;
pub const FD_FLAG_KNOWN_MASK: u16 = 0x000F;

/// Migratable segment bounds (`R9SEGS01`) for `/proc/<pid>/segments`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigSegmentsLayout {
    pub segments: Vec<DirtySegmentDesc>,
    pub heap: (u64, u64),
    pub stack: (u64, u64),
    pub tos: (u64, u64),
    pub entry: u64,
}

impl MigSegmentsLayout {
    pub const MAGIC: [u8; 8] = R9_SEGMENTS_MAGIC;
    pub const HDR_LEN: usize = 80;

    pub fn validate(&self) -> Result<()> {
        if self.segments.len() > MAX_DIRTY_SEGMENTS as usize {
            return Err("proc_mig: invalid dirty segment table");
        }
        validate_dirty_segment_set(&self.segments)
            .map_err(|_| "proc_mig: invalid dirty segment table")?;
        if self.heap.0 > self.heap.1 || self.stack.0 > self.stack.1 || self.tos.0 > self.tos.1 {
            return Err("proc_mig: invalid segments bounds");
        }
        Ok(())
    }

    pub fn wire_len(&self) -> usize {
        Self::HDR_LEN + self.segments.len() * DirtySegmentDesc::LEN
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.validate()?;
        let count =
            u16::try_from(self.segments.len()).map_err(|_| "proc_mig: too many segments")?;
        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 8].copy_from_slice(&Self::MAGIC);
        out[start + 8..start + 10].copy_from_slice(&SEGMENTS_WIRE_VERSION.to_le_bytes());
        out[start + 10..start + 12].copy_from_slice(&count.to_le_bytes());
        out[start + 16..start + 24].copy_from_slice(&self.entry.to_le_bytes());
        out[start + 24..start + 32].copy_from_slice(&self.heap.0.to_le_bytes());
        out[start + 32..start + 40].copy_from_slice(&self.heap.1.to_le_bytes());
        out[start + 40..start + 48].copy_from_slice(&self.stack.0.to_le_bytes());
        out[start + 48..start + 56].copy_from_slice(&self.stack.1.to_le_bytes());
        out[start + 56..start + 64].copy_from_slice(&self.tos.0.to_le_bytes());
        out[start + 64..start + 72].copy_from_slice(&self.tos.1.to_le_bytes());
        for seg in &self.segments {
            let off = out.len();
            out.resize(off + DirtySegmentDesc::LEN, 0);
            seg.encode(&mut out[off..off + DirtySegmentDesc::LEN])
                .map_err(|_| "proc_mig: invalid dirty segment")?;
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self> {
        if r.take(8)? != Self::MAGIC {
            return Err("proc_mig: bad segments magic");
        }
        if r.u16()? != SEGMENTS_WIRE_VERSION {
            return Err("proc_mig: unsupported segments version");
        }
        let count = r.u16()? as usize;
        if count > MAX_DIRTY_SEGMENTS as usize {
            return Err("proc_mig: too many segments");
        }
        if r.u32()? != 0 {
            return Err("proc_mig: nonzero segments reserved bytes");
        }
        let entry = r.u64()?;
        let heap = (r.u64()?, r.u64()?);
        let stack = (r.u64()?, r.u64()?);
        let tos = (r.u64()?, r.u64()?);
        if r.u64()? != 0 {
            return Err("proc_mig: nonzero segments reserved bytes");
        }
        let mut segments = Vec::with_capacity(count);
        for _ in 0..count {
            let bytes = r.take(DirtySegmentDesc::LEN)?;
            segments.push(
                DirtySegmentDesc::decode(bytes).map_err(|_| "proc_mig: invalid dirty segment")?,
            );
        }
        let layout = Self { segments, heap, stack, tos, entry };
        layout.validate()?;
        Ok(layout)
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut r = Reader::new(buf);
        let layout = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(layout)
    }
}

/// One sealed lazy-decrypt page staged through `/proc/<pid>/aead_stage`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AeadStageRecord {
    pub vpage: u64,
    pub session_id: u32,
    pub key_gen: u32,
    pub seq_nonce: u64,
    pub pkt_page_idx: u16,
    pub round: u16,
    pub ciphertext: [u8; 4096],
}

impl AeadStageRecord {
    pub const LEN: usize = 4128;

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        out.resize(start + Self::LEN, 0);
        out[start..start + 8].copy_from_slice(&self.vpage.to_le_bytes());
        out[start + 8..start + 12].copy_from_slice(&self.session_id.to_le_bytes());
        out[start + 12..start + 16].copy_from_slice(&self.key_gen.to_le_bytes());
        out[start + 16..start + 24].copy_from_slice(&self.seq_nonce.to_le_bytes());
        out[start + 24..start + 26].copy_from_slice(&self.pkt_page_idx.to_le_bytes());
        out[start + 26..start + 28].copy_from_slice(&self.round.to_le_bytes());
        out[start + 32..start + Self::LEN].copy_from_slice(&self.ciphertext);
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() != Self::LEN {
            return Err("proc_mig: malformed aead stage record");
        }
        if buf[28..32].iter().any(|&b| b != 0) {
            return Err("proc_mig: nonzero aead stage reserved bytes");
        }
        let mut ciphertext = [0u8; 4096];
        ciphertext.copy_from_slice(&buf[32..Self::LEN]);
        Ok(Self {
            vpage: u64::from_le_bytes(buf[0..8].try_into().unwrap()),
            session_id: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
            key_gen: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            seq_nonce: u64::from_le_bytes(buf[16..24].try_into().unwrap()),
            pkt_page_idx: u16::from_le_bytes(buf[24..26].try_into().unwrap()),
            round: u16::from_le_bytes(buf[26..28].try_into().unwrap()),
            ciphertext,
        })
    }
}

/// Per-thread metadata carried in [`SnapProcExt`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThreadExtMeta {
    pub tid: u32,
    pub flags: u32,
    pub notify_handler: u64,
    pub note_ureg: u64,
    pub note_stack_lo: u64,
    pub note_stack_hi: u64,
    pub sleep_rem_ms: u64,
    pub alarm_rem_ms: u64,
    pub tos_page: Vec<u8>,
    pub private_stack_pages: Vec<(u64, Vec<u8>)>,
    pub errstr: Vec<u8>,
    pub pending_notes: Vec<Vec<u8>>,
}

impl ThreadExtMeta {
    pub const HDR_LEN: usize = 72;

    pub fn validate(&self) -> Result<()> {
        if (self.flags & !THREAD_FLAG_KNOWN_MASK) != 0 {
            return Err("proc_mig: unknown thread flags");
        }
        if !self.tos_page.is_empty() && self.tos_page.len() != TOS_PAGE_BYTES {
            return Err("proc_mig: invalid tos page length");
        }
        if self.private_stack_pages.len() > u16::MAX as usize
            || self.pending_notes.len() > u16::MAX as usize
        {
            return Err("proc_mig: too many thread extension records");
        }
        if self.private_stack_pages.iter().any(|(_, page)| page.len() > 4096) {
            return Err("proc_mig: private stack page too large");
        }
        Ok(())
    }

    pub fn wire_len(&self) -> usize {
        let stacks: usize =
            self.private_stack_pages.iter().map(|(_, page)| 16 + padded(page.len())).sum();
        let notes: usize = self.pending_notes.iter().map(|note| 8 + padded(note.len())).sum();
        Self::HDR_LEN
            + self.tos_page.len()
            + padded(self.errstr.len())
            + stacks
            + notes
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.validate()?;
        let tos_len = u32::try_from(self.tos_page.len())
            .map_err(|_| "proc_mig: invalid tos page length")?;
        let errstr_len = u32::try_from(self.errstr.len())
            .map_err(|_| "proc_mig: thread errstr too big")?;
        let private_count = u16::try_from(self.private_stack_pages.len())
            .map_err(|_| "proc_mig: too many private stack pages")?;
        let pending_count = u16::try_from(self.pending_notes.len())
            .map_err(|_| "proc_mig: too many pending notes")?;
        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 4].copy_from_slice(&self.tid.to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&self.flags.to_le_bytes());
        out[start + 8..start + 16].copy_from_slice(&self.notify_handler.to_le_bytes());
        out[start + 16..start + 24].copy_from_slice(&self.note_ureg.to_le_bytes());
        out[start + 24..start + 32].copy_from_slice(&self.note_stack_lo.to_le_bytes());
        out[start + 32..start + 40].copy_from_slice(&self.note_stack_hi.to_le_bytes());
        out[start + 40..start + 48].copy_from_slice(&self.sleep_rem_ms.to_le_bytes());
        out[start + 48..start + 56].copy_from_slice(&self.alarm_rem_ms.to_le_bytes());
        out[start + 56..start + 60].copy_from_slice(&tos_len.to_le_bytes());
        out[start + 60..start + 64].copy_from_slice(&errstr_len.to_le_bytes());
        out[start + 64..start + 66].copy_from_slice(&private_count.to_le_bytes());
        out[start + 66..start + 68].copy_from_slice(&pending_count.to_le_bytes());
        out.extend_from_slice(&self.tos_page);
        push_padded(out, &self.errstr);
        for (page_no, bytes) in &self.private_stack_pages {
            let page_len = u32::try_from(bytes.len())
                .map_err(|_| "proc_mig: private stack page too large")?;
            let off = out.len();
            out.resize(off + 16, 0);
            out[off..off + 8].copy_from_slice(&page_no.to_le_bytes());
            out[off + 8..off + 12].copy_from_slice(&page_len.to_le_bytes());
            push_padded(out, bytes);
        }
        for note in &self.pending_notes {
            let note_len = u32::try_from(note.len())
                .map_err(|_| "proc_mig: pending note too big")?;
            let off = out.len();
            out.resize(off + 8, 0);
            out[off..off + 4].copy_from_slice(&note_len.to_le_bytes());
            push_padded(out, note);
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self> {
        let tid = r.u32()?;
        let flags = r.u32()?;
        if (flags & !THREAD_FLAG_KNOWN_MASK) != 0 {
            return Err("proc_mig: unknown thread flags");
        }
        let notify_handler = r.u64()?;
        let note_ureg = r.u64()?;
        let note_stack_lo = r.u64()?;
        let note_stack_hi = r.u64()?;
        let sleep_rem_ms = r.u64()?;
        let alarm_rem_ms = r.u64()?;
        let tos_len = r.u32()? as usize;
        let errstr_len = r.u32()? as usize;
        let private_count = r.u16()? as usize;
        let pending_count = r.u16()? as usize;
        if r.u32()? != 0 {
            return Err("proc_mig: nonzero thread ext reserved bytes");
        }
        if tos_len != 0 && tos_len != TOS_PAGE_BYTES {
            return Err("proc_mig: invalid tos page length");
        }
        let tos_page = r.take(tos_len)?.to_vec();
        let errstr = r.padded_bytes(errstr_len)?;
        if private_count > r.remaining() / 16 {
            return Err("proc_mig: truncated private stack pages");
        }
        let mut private_stack_pages = Vec::with_capacity(private_count);
        for _ in 0..private_count {
            let page_no = r.u64()?;
            let len = r.u32()? as usize;
            if len > 4096 {
                return Err("proc_mig: private stack page too large");
            }
            if r.u32()? != 0 {
                return Err("proc_mig: nonzero private stack reserved bytes");
            }
            private_stack_pages.push((page_no, r.padded_bytes(len)?));
        }
        if pending_count > r.remaining() / 8 {
            return Err("proc_mig: truncated pending notes");
        }
        let mut pending_notes = Vec::with_capacity(pending_count);
        for _ in 0..pending_count {
            let len = r.u32()? as usize;
            if r.u32()? != 0 {
                return Err("proc_mig: nonzero pending note reserved bytes");
            }
            pending_notes.push(r.padded_bytes(len)?);
        }
        Ok(Self {
            tid,
            flags,
            notify_handler,
            note_ureg,
            note_stack_lo,
            note_stack_hi,
            sleep_rem_ms,
            alarm_rem_ms,
            tos_page,
            private_stack_pages,
            errstr,
            pending_notes,
        })
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut r = Reader::new(buf);
        let meta = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(meta)
    }
}

/// Per-FD auxiliary metadata carried in [`SnapProcExt`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapFdAux {
    pub fd: u32,
    pub chan_flags: u16,
    pub shared_off_group: u32,
    pub pipe_group_id: u32,
    pub pipe_end: u8,
    pub path: Vec<u8>,
}

impl SnapFdAux {
    pub const HDR_LEN: usize = 24;

    pub fn validate(&self) -> Result<()> {
        if (self.chan_flags & !FD_FLAG_KNOWN_MASK) != 0 {
            return Err("proc_mig: unknown fd flags");
        }
        if self.pipe_end > 1 {
            return Err("proc_mig: invalid pipe end");
        }
        Ok(())
    }

    pub fn wire_len(&self) -> usize {
        Self::HDR_LEN + padded(self.path.len())
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.validate()?;
        let path_len =
            u32::try_from(self.path.len()).map_err(|_| "proc_mig: fd path too big")?;
        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 4].copy_from_slice(&self.fd.to_le_bytes());
        out[start + 4..start + 6].copy_from_slice(&self.chan_flags.to_le_bytes());
        out[start + 6] = self.pipe_end;
        out[start + 8..start + 12].copy_from_slice(&self.shared_off_group.to_le_bytes());
        out[start + 12..start + 16].copy_from_slice(&self.pipe_group_id.to_le_bytes());
        out[start + 16..start + 20].copy_from_slice(&path_len.to_le_bytes());
        push_padded(out, &self.path);
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self> {
        let fd = r.u32()?;
        let chan_flags = r.u16()?;
        let pipe_end = r.u8()?;
        if r.u8()? != 0 {
            return Err("proc_mig: nonzero fd aux reserved bytes");
        }
        let shared_off_group = r.u32()?;
        let pipe_group_id = r.u32()?;
        let path_len = r.u32()? as usize;
        if r.u32()? != 0 {
            return Err("proc_mig: nonzero fd aux reserved bytes");
        }
        let aux = Self {
            fd,
            chan_flags,
            shared_off_group,
            pipe_group_id,
            pipe_end,
            path: r.padded_bytes(path_len)?,
        };
        aux.validate()?;
        Ok(aux)
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut r = Reader::new(buf);
        let aux = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(aux)
    }
}

/// One intra-group pipe's snapshot state carried in [`SnapProcExt`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapPipeState {
    pub pipe_group_id: u32,
    pub end0_closed: bool,
    pub end1_closed: bool,
    pub q0: Vec<u8>,
    pub q1: Vec<u8>,
}

impl SnapPipeState {
    pub const HDR_LEN: usize = 24;

    pub fn validate(&self) -> Result<()> {
        if self.q0.len() > crate::devpipe::PIPE_Q_CAP
            || self.q1.len() > crate::devpipe::PIPE_Q_CAP
        {
            return Err("proc_mig: pipe queue exceeds capacity");
        }
        Ok(())
    }

    pub fn wire_len(&self) -> usize {
        Self::HDR_LEN + padded(self.q0.len()) + padded(self.q1.len())
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.validate()?;
        let q0_len = u32::try_from(self.q0.len()).map_err(|_| "proc_mig: pipe queue too big")?;
        let q1_len = u32::try_from(self.q1.len()).map_err(|_| "proc_mig: pipe queue too big")?;
        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 4].copy_from_slice(&self.pipe_group_id.to_le_bytes());
        out[start + 4] = u8::from(self.end0_closed);
        out[start + 5] = u8::from(self.end1_closed);
        out[start + 8..start + 12].copy_from_slice(&q0_len.to_le_bytes());
        out[start + 12..start + 16].copy_from_slice(&q1_len.to_le_bytes());
        push_padded(out, &self.q0);
        push_padded(out, &self.q1);
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self> {
        let pipe_group_id = r.u32()?;
        let end0 = r.u8()?;
        let end1 = r.u8()?;
        if end0 > 1 || end1 > 1 {
            return Err("proc_mig: malformed pipe closed flag");
        }
        if r.u16()? != 0 {
            return Err("proc_mig: nonzero pipe reserved bytes");
        }
        let q0_len = r.u32()? as usize;
        let q1_len = r.u32()? as usize;
        if r.u64()? != 0 {
            return Err("proc_mig: nonzero pipe reserved bytes");
        }
        if q0_len > crate::devpipe::PIPE_Q_CAP || q1_len > crate::devpipe::PIPE_Q_CAP {
            return Err("proc_mig: pipe queue exceeds capacity");
        }
        let pipe = Self {
            pipe_group_id,
            end0_closed: end0 == 1,
            end1_closed: end1 == 1,
            q0: r.padded_bytes(q0_len)?,
            q1: r.padded_bytes(q1_len)?,
        };
        Ok(pipe)
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        let mut r = Reader::new(buf);
        let pipe = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(pipe)
    }
}

/// Extended process snapshot (`R9PEXT01`), appended inside `ns_blob` after
/// the [`NsMountEntry`] records and covered by `ns_blob_bytes`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapProcExt {
    pub name: Vec<u8>,
    pub user: Vec<u8>,
    pub argv: Vec<u8>,
    pub cwd: Vec<u8>,
    pub root: Vec<u8>,
    pub noattach: bool,
    pub env: Vec<(Vec<u8>, Vec<u8>)>,
    pub segments: MigSegmentsLayout,
    pub thread_ext: Vec<ThreadExtMeta>,
    pub fd_aux: Vec<SnapFdAux>,
    pub pipes: Vec<SnapPipeState>,
}

impl SnapProcExt {
    pub const MAGIC: [u8; 8] = R9_PROC_EXT_MAGIC;
    pub const HDR_LEN: usize = 64;

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let name_len = u32::try_from(self.name.len()).map_err(|_| "proc_mig: ext name too big")?;
        let user_len = u32::try_from(self.user.len()).map_err(|_| "proc_mig: ext user too big")?;
        let argv_len = u32::try_from(self.argv.len()).map_err(|_| "proc_mig: ext argv too big")?;
        let cwd_len = u32::try_from(self.cwd.len()).map_err(|_| "proc_mig: ext cwd too big")?;
        let root_len = u32::try_from(self.root.len()).map_err(|_| "proc_mig: ext root too big")?;
        let env_count = u32::try_from(self.env.len()).map_err(|_| "proc_mig: ext env too big")?;
        let thread_ext_count =
            u32::try_from(self.thread_ext.len()).map_err(|_| "proc_mig: ext threads too big")?;
        let fd_aux_count =
            u32::try_from(self.fd_aux.len()).map_err(|_| "proc_mig: ext fds too big")?;
        let pipes_count =
            u32::try_from(self.pipes.len()).map_err(|_| "proc_mig: ext pipes too big")?;
        let start = out.len();
        out.resize(start + Self::HDR_LEN, 0);
        out[start..start + 8].copy_from_slice(&Self::MAGIC);
        out[start + 8..start + 10].copy_from_slice(&PROC_EXT_WIRE_VERSION.to_le_bytes());
        out[start + 12] = u8::from(self.noattach);
        out[start + 16..start + 20].copy_from_slice(&name_len.to_le_bytes());
        out[start + 20..start + 24].copy_from_slice(&user_len.to_le_bytes());
        out[start + 24..start + 28].copy_from_slice(&argv_len.to_le_bytes());
        out[start + 28..start + 32].copy_from_slice(&cwd_len.to_le_bytes());
        out[start + 32..start + 36].copy_from_slice(&root_len.to_le_bytes());
        out[start + 36..start + 40].copy_from_slice(&env_count.to_le_bytes());
        out[start + 40..start + 44].copy_from_slice(&thread_ext_count.to_le_bytes());
        out[start + 44..start + 48].copy_from_slice(&fd_aux_count.to_le_bytes());
        out[start + 48..start + 52].copy_from_slice(&pipes_count.to_le_bytes());
        push_padded(out, &self.name);
        push_padded(out, &self.user);
        push_padded(out, &self.argv);
        push_padded(out, &self.cwd);
        push_padded(out, &self.root);
        for (key, value) in &self.env {
            let key_len =
                u32::try_from(key.len()).map_err(|_| "proc_mig: env key too big")?;
            let val_len =
                u32::try_from(value.len()).map_err(|_| "proc_mig: env value too big")?;
            let off = out.len();
            out.resize(off + 8, 0);
            out[off..off + 4].copy_from_slice(&key_len.to_le_bytes());
            out[off + 4..off + 8].copy_from_slice(&val_len.to_le_bytes());
            push_padded(out, key);
            push_padded(out, value);
        }
        self.segments.encode(out)?;
        for meta in &self.thread_ext {
            meta.encode(out)?;
        }
        for aux in &self.fd_aux {
            aux.encode(out)?;
        }
        for pipe in &self.pipes {
            pipe.encode(out)?;
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self> {
        if r.take(8)? != Self::MAGIC {
            return Err("proc_mig: bad proc-ext magic");
        }
        if r.u16()? != PROC_EXT_WIRE_VERSION {
            return Err("proc_mig: unsupported proc-ext version");
        }
        if r.u16()? != 0 {
            return Err("proc_mig: nonzero proc-ext reserved bytes");
        }
        let noattach = r.u8()?;
        if noattach > 1 {
            return Err("proc_mig: malformed proc-ext noattach");
        }
        if r.take(3)?.iter().any(|&b| b != 0) {
            return Err("proc_mig: nonzero proc-ext reserved bytes");
        }
        let name_len = r.u32()? as usize;
        let user_len = r.u32()? as usize;
        let argv_len = r.u32()? as usize;
        let cwd_len = r.u32()? as usize;
        let root_len = r.u32()? as usize;
        let env_count = r.u32()? as usize;
        let thread_ext_count = r.u32()? as usize;
        let fd_aux_count = r.u32()? as usize;
        let pipes_count = r.u32()? as usize;
        if r.u32()? != 0 || r.u64()? != 0 {
            return Err("proc_mig: nonzero proc-ext reserved bytes");
        }
        let name = r.padded_bytes(name_len)?;
        let user = r.padded_bytes(user_len)?;
        let argv = r.padded_bytes(argv_len)?;
        let cwd = r.padded_bytes(cwd_len)?;
        let root = r.padded_bytes(root_len)?;
        if env_count > r.remaining() / 8 {
            return Err("proc_mig: truncated env records");
        }
        let mut env = Vec::with_capacity(env_count);
        for _ in 0..env_count {
            let key_len = r.u32()? as usize;
            let val_len = r.u32()? as usize;
            env.push((r.padded_bytes(key_len)?, r.padded_bytes(val_len)?));
        }
        let segments = MigSegmentsLayout::decode_from(r)?;
        if thread_ext_count > r.remaining() / ThreadExtMeta::HDR_LEN {
            return Err("proc_mig: truncated thread extension records");
        }
        let mut thread_ext = Vec::with_capacity(thread_ext_count);
        for _ in 0..thread_ext_count {
            thread_ext.push(ThreadExtMeta::decode_from(r)?);
        }
        if fd_aux_count > r.remaining() / SnapFdAux::HDR_LEN {
            return Err("proc_mig: truncated fd aux records");
        }
        let mut fd_aux = Vec::with_capacity(fd_aux_count);
        for _ in 0..fd_aux_count {
            fd_aux.push(SnapFdAux::decode_from(r)?);
        }
        if pipes_count > r.remaining() / SnapPipeState::HDR_LEN {
            return Err("proc_mig: truncated pipe records");
        }
        let mut pipes = Vec::with_capacity(pipes_count);
        for _ in 0..pipes_count {
            pipes.push(SnapPipeState::decode_from(r)?);
        }
        Ok(Self {
            name,
            user,
            argv,
            cwd,
            root,
            noattach: noattach == 1,
            env,
            segments,
            thread_ext,
            fd_aux,
            pipes,
        })
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() > MAX_SNAP_BYTES as usize {
            return Err(ESNAPTOOBIG);
        }
        let mut r = Reader::new(buf);
        let ext = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(ext)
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
    pub ext: Option<SnapProcExt>,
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

    fn create_mig_container(&self) -> Result<u64> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn read_proc_mem(&self, _pid: u64, _offset: u64, _dst: &mut [u8]) -> Result<usize> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn write_proc_mem(&self, _pid: u64, _offset: u64, _src: &[u8]) -> Result<usize> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn stage_aead_page(&self, _pid: u64, _rec: &AeadStageRecord) -> Result<()> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn read_mig_segments(&self, _pid: u64) -> Result<MigSegmentsLayout> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn install_mig_segments(&self, _pid: u64, _layout: &MigSegmentsLayout) -> Result<()> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn restore_proc_snap(
        &self,
        _pid: u64,
        _snap: &ProcSnapData,
        _principal: Principal,
        _login_bytes: &[u8],
    ) -> Result<()> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn commit_mig_container(&self, _pid: u64) -> Result<()> {
        Err(MIG_NOT_SUPPORTED)
    }

    fn reap_frozen_group(&self, _pid: u64) -> Result<()> {
        Err(MIG_NOT_SUPPORTED)
    }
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
// RAS task-migration producer (spec §6.1 kind 4)
// ---------------------------------------------------------------------------

/// Deterministic placeholder local node identity for migration RAS events.
pub const PROC_MIG_RAS_SOURCE_NODE_ID: [u8; 16] = *b"r9.proc.mig.node";

/// One task-migration lifecycle phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationRasPhase {
    Begin,
    Commit,
    Abort,
}

impl MigrationRasPhase {
    const fn severity(self) -> RasSeverity {
        match self {
            MigrationRasPhase::Begin | MigrationRasPhase::Commit => RasSeverity::Info,
            MigrationRasPhase::Abort => RasSeverity::Warning,
        }
    }
}

/// Pure task-migration lifecycle tracker (kind 4).
///
/// `begin` opens one `(pid, proc_gen)` migration; `commit` and `abort`
/// emit only for an open migration and retire it.  The event's `pid` and
/// `proc_gen` identify the process; `affected_id` repeats the pid as the
/// affected resource.  Begin/commit are informational, abort is a warning.
pub struct MigrationRas {
    source_node_id: [u8; 16],
    next_seq: u64,
    active: Vec<(u32, u64)>,
}

impl MigrationRas {
    /// Build a tracker starting at sequence 1.
    pub const fn new(source_node_id: [u8; 16]) -> MigrationRas {
        MigrationRas { source_node_id, next_seq: 1, active: Vec::new() }
    }

    fn event(&mut self, phase: MigrationRasPhase, pid: u32, proc_gen: u64) -> RasEvent {
        let event = RasEvent {
            event_kind: RasEventKind::TaskMigration,
            severity: phase.severity(),
            affected_id: pid,
            source_node_id: self.source_node_id,
            event_seq: self.next_seq,
            timestamp_ns: 0,
            eta_ns: u64::MAX,
            pid,
            proc_gen,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        event
    }

    /// Begin a migration for `(pid, proc_gen)`; duplicate begins emit nothing.
    pub fn begin(&mut self, pid: u32, proc_gen: u64) -> Option<RasEvent> {
        if pid == u32::MAX || self.active.contains(&(pid, proc_gen)) {
            return None;
        }
        self.active.push((pid, proc_gen));
        Some(self.event(MigrationRasPhase::Begin, pid, proc_gen))
    }

    fn retire(&mut self, pid: u32, proc_gen: u64) -> bool {
        let Some(pos) = self.active.iter().position(|&entry| entry == (pid, proc_gen)) else {
            return false;
        };
        self.active.remove(pos);
        true
    }

    /// Commit an open migration; emits only once it was begun.
    pub fn commit(&mut self, pid: u32, proc_gen: u64) -> Option<RasEvent> {
        if !self.retire(pid, proc_gen) {
            return None;
        }
        Some(self.event(MigrationRasPhase::Commit, pid, proc_gen))
    }

    /// Abort an open migration; emits a warning only once it was begun.
    pub fn abort(&mut self, pid: u32, proc_gen: u64) -> Option<RasEvent> {
        if !self.retire(pid, proc_gen) {
            return None;
        }
        Some(self.event(MigrationRasPhase::Abort, pid, proc_gen))
    }
}

static MIGRATION_RAS: Lock<MigrationRas> =
    Lock::new("proc-mig-ras", MigrationRas::new(PROC_MIG_RAS_SOURCE_NODE_ID));

fn publish_migration_event(event: Option<RasEvent>) -> Option<RasEvent> {
    if let Some(event) = event {
        let _ = crate::ras::publish_local_event(event);
        Some(event)
    } else {
        None
    }
}

/// Producer hook: migration began for `(pid, proc_gen)`.
pub fn migration_ras_begin(pid: u32, proc_gen: u64) -> Option<RasEvent> {
    let event = {
        let node = LockNode::new();
        MIGRATION_RAS.lock(&node).begin(pid, proc_gen)
    };
    publish_migration_event(event)
}

/// Producer hook: migration committed for `(pid, proc_gen)`.
pub fn migration_ras_commit(pid: u32, proc_gen: u64) -> Option<RasEvent> {
    let event = {
        let node = LockNode::new();
        MIGRATION_RAS.lock(&node).commit(pid, proc_gen)
    };
    publish_migration_event(event)
}

/// Producer hook: migration aborted for `(pid, proc_gen)`.
pub fn migration_ras_abort(pid: u32, proc_gen: u64) -> Option<RasEvent> {
    let event = {
        let node = LockNode::new();
        MIGRATION_RAS.lock(&node).abort(pid, proc_gen)
    };
    publish_migration_event(event)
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

fn decode_identity_block(block: &[u8]) -> Result<Principal> {
    if !(PSNAP_MIN_IDENTITY_BYTES as usize..=PSNAP_MAX_IDENTITY_BYTES as usize)
        .contains(&block.len())
    {
        return Err("proc_mig: invalid login block length");
    }
    let parsed = crypto::identity::login::ParsedLogin::decode(block)
        .map_err(|_| "proc_mig: invalid login block")?;
    parsed.login.validate().map_err(|_| "proc_mig: invalid login block")?;
    crate::principal::ensure_sid_usable(&parsed.login)?;
    Ok(parsed.login)
}

/// Build the canonical identity-bearing `R9PSNAP\0` `/proc/<pid>/snap` stream.
///
/// Fails closed before any record is built for a private/non-swappable
/// process (`factotum`), a process that is not frozen, or a missing/invalid
/// `R9LOGIN\0` identity block.
pub fn encode_proc_snap(data: &ProcSnapData, login_block: &[u8]) -> Result<Vec<u8>> {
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
    if data.ext.as_ref().is_some_and(|ext| ext.user.is_empty() || ext.user == b"none") {
        return Err("principal: unrepresentable snapshot identity");
    }
    decode_identity_block(login_block)?;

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
    if let Some(ext) = &data.ext {
        ext.encode(&mut ns_blob)?;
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

    let identity_bytes =
        u32::try_from(login_block.len()).map_err(|_| "proc_mig: login block too big")?;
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

    let total = hdr.total_len(identity_bytes);
    if total > u64::from(MAX_SNAP_BYTES) {
        return Err(ESNAPTOOBIG);
    }
    let mut out = vec![0u8; ProcSnapHeader::LEN];
    hdr.encode_identity(&mut out[..ProcSnapHeader::LEN], identity_bytes)
        .map_err(|_| "proc_mig: invalid snapshot header")?;
    out.extend_from_slice(&ureg_blob);
    out.extend_from_slice(&fd_records);
    out.extend_from_slice(&ns_blob);
    out.extend_from_slice(login_block);
    if out.len() > MAX_SNAP_BYTES as usize {
        return Err(ESNAPTOOBIG);
    }
    Ok(out)
}

/// Build a canonical snapshot for `principal`, whose canonical identity block
/// must be bound in the active principal table.
pub fn encode_identified(
    data: &ProcSnapData,
    principal: impl Into<Option<Principal>>,
) -> Result<Vec<u8>> {
    let principal = principal.into().ok_or("proc_mig: snapshot requires a principal")?;
    let block = crate::principal::snapshot_block(principal)?;
    if decode_identity_block(&block)? != principal {
        return Err("proc_mig: snapshot login mismatch");
    }
    encode_proc_snap(data, &block)
}

/// The mandatory trailing canonical `R9LOGIN\0` identity block of a snapshot.
pub fn snapshot_login(stream: &[u8]) -> Result<&[u8]> {
    let (header, identity_len) = ProcSnapHeader::decode_with_identity(stream).map_err(|e| match e {
        MigWireError::NonMigratablePrivateProcess => NON_MIGRATABLE,
        _ => "proc_mig: invalid snapshot header",
    })?;
    let total = header.total_len(identity_len);
    if total > u64::from(MAX_SNAP_BYTES) {
        return Err(ESNAPTOOBIG);
    }
    if total != stream.len() as u64 {
        return Err("proc_mig: invalid snapshot envelope");
    }
    let data_len = usize::try_from(header.data_len()).map_err(|_| "proc_mig: invalid snapshot envelope")?;
    let block = stream.get(data_len..).ok_or("proc_mig: invalid snapshot envelope")?;
    if block.len() != identity_len as usize {
        return Err("proc_mig: invalid snapshot envelope");
    }
    decode_identity_block(block)?;
    Ok(block)
}

/// Check envelope framing and the mandatory identity block, not thread/fd/
/// namespace semantics or provenance.
pub fn snapshot_principal(stream: &[u8]) -> Result<Principal> {
    decode_identity_block(snapshot_login(stream)?)
}

/// Decode a whole `R9PSNAP\0` snapshot, preserving its exact thread, fd,
/// mount and optional extended records and its mandatory principal identity.
pub fn decode_proc_snap(buf: &[u8]) -> Result<(ProcSnapData, Principal)> {
    if buf.len() > MAX_SNAP_BYTES as usize {
        return Err(ESNAPTOOBIG);
    }
    let (hdr, identity_len) = ProcSnapHeader::decode_with_identity(buf).map_err(|e| match e {
        MigWireError::NonMigratablePrivateProcess => NON_MIGRATABLE,
        _ => "proc_mig: invalid snapshot header",
    })?;
    let total = hdr.total_len(identity_len);
    if total > u64::from(MAX_SNAP_BYTES) {
        return Err(ESNAPTOOBIG);
    }
    if total != buf.len() as u64 {
        return Err("proc_mig: invalid snapshot envelope");
    }
    let data_end =
        usize::try_from(hdr.data_len()).map_err(|_| "proc_mig: invalid snapshot envelope")?;
    let block = buf.get(data_end..).ok_or("proc_mig: invalid snapshot envelope")?;
    if block.len() != identity_len as usize {
        return Err("proc_mig: invalid snapshot envelope");
    }
    let principal = decode_identity_block(block)?;

    let mut pos = ProcSnapHeader::LEN;
    let ureg_end =
        pos.checked_add(hdr.ureg_blob_bytes as usize).ok_or("proc_mig: malformed snapshot")?;
    if ureg_end > data_end {
        return Err("proc_mig: truncated snapshot");
    }
    let mut threads = Vec::with_capacity(hdr.thread_count as usize);
    let mut thread_slots = BTreeSet::new();
    for _ in 0..hdr.thread_count {
        let thread = ProcSnapThread::decode(&buf[pos..ureg_end])?;
        if !thread_slots.insert(thread.slot) {
            return Err("proc_mig: duplicate snapshot thread slot");
        }
        let len = thread.wire_len();
        pos = pos.checked_add(len).ok_or("proc_mig: malformed snapshot")?;
        if pos > ureg_end {
            return Err("proc_mig: truncated snapshot");
        }
        threads.push(thread);
    }
    if pos != ureg_end {
        return Err("proc_mig: malformed snapshot thread blob");
    }

    let fd_bytes = (hdr.fd_count as usize)
        .checked_mul(SnapFdRecord::LEN)
        .ok_or("proc_mig: malformed snapshot")?;
    let fd_end = pos.checked_add(fd_bytes).ok_or("proc_mig: malformed snapshot")?;
    if fd_end > data_end {
        return Err("proc_mig: truncated snapshot");
    }
    let mut fds = Vec::with_capacity(hdr.fd_count as usize);
    let mut fd_numbers = BTreeSet::new();
    for _ in 0..hdr.fd_count {
        let rec = SnapFdRecord::decode(&buf[pos..pos + SnapFdRecord::LEN])
            .map_err(|_| "proc_mig: invalid snapshot fd record")?;
        if !fd_numbers.insert(rec.fd) {
            return Err("proc_mig: duplicate snapshot fd");
        }
        fds.push(rec);
        pos += SnapFdRecord::LEN;
    }
    if pos != fd_end {
        return Err("proc_mig: malformed snapshot fd blob");
    }

    let ns_end =
        pos.checked_add(hdr.ns_blob_bytes as usize).ok_or("proc_mig: malformed snapshot")?;
    if ns_end > data_end {
        return Err("proc_mig: truncated snapshot");
    }
    let ns_bytes = &buf[pos..ns_end];
    let mut nspos = 0usize;
    let mut ns_mounts = Vec::with_capacity(hdr.ns_mount_count as usize);
    let mut mount_slots = BTreeSet::new();
    for _ in 0..hdr.ns_mount_count {
        if nspos >= ns_bytes.len() {
            return Err("proc_mig: truncated snapshot mounts");
        }
        let mount = NsMountEntry::decode(&ns_bytes[nspos..])?;
        if !mount_slots.insert(mount.mount_slot) {
            return Err("proc_mig: duplicate mount slot");
        }
        let len = mount.wire_len();
        nspos = nspos.checked_add(len).ok_or("proc_mig: malformed snapshot")?;
        if nspos > ns_bytes.len() {
            return Err("proc_mig: truncated snapshot mounts");
        }
        ns_mounts.push(mount);
    }
    let ext = if nspos < ns_bytes.len() {
        Some(SnapProcExt::decode(&ns_bytes[nspos..])?)
    } else {
        None
    };
    if ext.as_ref().is_some_and(|ext| ext.user.is_empty() || ext.user == b"none") {
        return Err("principal: unrepresentable snapshot identity");
    }
    if ns_end != data_end {
        return Err("proc_mig: invalid snapshot envelope");
    }

    Ok((
        ProcSnapData {
            arch: hdr.arch,
            pid: hdr.pid,
            sec_flags: hdr.proc_sec_flags,
            frozen: true,
            threads,
            fds,
            ns_mounts,
            ext,
        },
        principal,
    ))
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

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or("proc_mig: malformed record")?;
        if end > self.buf.len() {
            return Err("proc_mig: truncated record");
        }
        let bytes = &self.buf[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn padded_bytes(&mut self, len: usize) -> Result<Vec<u8>> {
        let bytes = self.take(len)?.to_vec();
        let padding = self.take(pad8(len))?;
        if padding.iter().any(|&b| b != 0) {
            return Err("proc_mig: nonzero record padding");
        }
        Ok(bytes)
    }

    fn finish(self) -> Result<()> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err("proc_mig: trailing record bytes")
        }
    }
}
