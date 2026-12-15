//! The `R9VENUS1` shadow creation ring (ADR-008 Rev 2, Phase M.6).
//!
//! Steady-state Vulkan work is transient draw/dispatch traffic; only
//! long-lived object creation must exist on the destination host Venus
//! renderer after cutover.  [`VenusShadowLog`] keeps that compact live set,
//! prunes it on `vkDestroy*`, and serializes it in creation order as the
//! canonical `VenusReplayHeader` + 8-byte-aligned `VenusReplayRecordHdr`
//! image defined by `port/src/migration_wire.rs`.
//!
//! Blob binding records carry only IDs, sizes, usage, the `rio` surface id
//! and the 32-byte Venti score.  Immutable weights are rehydrated on the
//! destination by a [`VentiWeightResolver`], so no weight payload byte ever
//! enters this ring or the migration stream.
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::blob::BlobUsage;
use crate::context::{FenceId, GpuContext, GpuResId, VenusError};
use crate::transport::GpuTransport;

pub const R9_VENUS_MAGIC: [u8; 8] = *b"R9VENUS1";
pub const MIG_WIRE_VERSION: u16 = 1;
pub const MAX_VENUS_REPLAY_BYTES: u32 = 16 * 1024 * 1024;
pub const VENUS_REPLAY_HEADER_LEN: usize = 64;
pub const VENUS_REPLAY_RECORD_HDR_LEN: usize = 16;

/// Canonical wire refusals, mirroring `port/src/migration_wire.rs`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigWireError {
    BufferTooSmall { needed: usize, got: usize },
    BadMagic,
    UnsupportedVersion(u16),
    UnknownFlags(u32),
    NonZeroReserved,
    UnalignedLength(u32),
    CountExceedsCeiling { count: u32, max: u32 },
    TrailingBytes(usize),
    InvalidVenusCmdType(u16),
    MissingVentiScore,
    UnexpectedVentiScore,
    InvalidWsysSurface,
}

/// The nine long-lived Venus creation commands the ring records.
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
    pub const fn from_u16(value: u16) -> Result<Self, MigWireError> {
        match value {
            1 => Ok(Self::CreateInstance),
            2 => Ok(Self::CreateDevice),
            3 => Ok(Self::CreateShaderModuleSpv),
            4 => Ok(Self::CreateDescriptorLayout),
            5 => Ok(Self::CreatePipelineLayout),
            6 => Ok(Self::CreateComputePipeline),
            7 => Ok(Self::CreateGraphicsPipeline),
            8 => Ok(Self::AllocateAndBindBlob),
            9 => Ok(Self::CreateSamplerOrView),
            _ => Err(MigWireError::InvalidVenusCmdType(value)),
        }
    }
}

#[inline]
const fn align_up_8(n: usize) -> Option<usize> {
    match n.checked_add(7) {
        Some(value) => Some(value & !7),
        None => None,
    }
}

#[inline]
fn check_all_zero(slice: &[u8]) -> Result<(), MigWireError> {
    if slice.iter().any(|&byte| byte != 0) {
        return Err(MigWireError::NonZeroReserved);
    }
    Ok(())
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

/// The 64-byte `R9VENUS1` ring header.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayHeader {
    pub record_count: u32,
    pub payload_byte_len: u32,
    pub head_seq: u64,
    pub tail_seq: u64,
}

impl VenusReplayHeader {
    pub const LEN: usize = VENUS_REPLAY_HEADER_LEN;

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
        let version = read_u16_le(buf, 8);
        if version != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(version));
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
        if self.record_count != 0 {
            if self.head_seq == 0 {
                return Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 });
            }
            let span = self.tail_seq - self.head_seq;
            if span < u64::from(self.record_count - 1) {
                return Err(MigWireError::CountExceedsCeiling {
                    count: self.record_count,
                    max: u32::try_from(span.saturating_add(1)).unwrap_or(u32::MAX),
                });
            }
        }
        Ok(())
    }
}

/// The 16-byte prefix of one replayable creation command.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayRecordHdr {
    pub cmd_kind: VenusCmdKind,
    pub object_handle_id: u64,
    pub venus_pkt_len: u32,
}

impl VenusReplayRecordHdr {
    pub const LEN: usize = VENUS_REPLAY_RECORD_HDR_LEN;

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
// Blob binding records
// ---------------------------------------------------------------------------

pub const BLOB_BINDING_MAGIC: [u8; 4] = *b"R9BB";
pub const BLOB_BINDING_LEN: usize = 64;
pub const BLOB_FLAG_VENTI_SCORE: u8 = 1 << 0;
pub const BLOB_FLAG_RIO_SURFACE: u8 = 1 << 1;
pub const BLOB_FLAG_KNOWN: u8 = BLOB_FLAG_VENTI_SCORE | BLOB_FLAG_RIO_SURFACE;

const BLOB_USAGE_MAPPABLE: u8 = 1;
const BLOB_USAGE_SHAREABLE: u8 = 2;

/// The opaque payload of one `AllocateAndBindBlob` replay record.  It names
/// the source host id, which the destination [`GpuResRemapTable`] maps to
/// the freshly allocated target resource.  Weight bytes are never included.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BlobBinding {
    pub old_res_id: GpuResId,
    pub byte_size: u64,
    pub usage: BlobUsage,
    pub wsys_surface_id: u32,
    pub slot_id: u32,
    pub venti_score: [u8; 32],
}

impl BlobBinding {
    pub fn has_venti_score(&self) -> bool {
        self.venti_score != [0u8; 32]
    }

    pub fn encode(&self) -> Result<[u8; BLOB_BINDING_LEN], MigWireError> {
        self.validate()?;
        let mut out = [0u8; BLOB_BINDING_LEN];
        out[0..4].copy_from_slice(&BLOB_BINDING_MAGIC);
        out[4..8].copy_from_slice(&self.old_res_id.to_le_bytes());
        out[8..16].copy_from_slice(&self.byte_size.to_le_bytes());
        out[16] = match self.usage {
            BlobUsage::HostMappableStaging => BLOB_USAGE_MAPPABLE,
            BlobUsage::DeviceRenderTarget => BLOB_USAGE_SHAREABLE,
        };
        if self.has_venti_score() {
            out[17] |= BLOB_FLAG_VENTI_SCORE;
        }
        if self.wsys_surface_id != 0 {
            out[17] |= BLOB_FLAG_RIO_SURFACE;
        }
        out[20..24].copy_from_slice(&self.wsys_surface_id.to_le_bytes());
        out[24..28].copy_from_slice(&self.slot_id.to_le_bytes());
        out[32..64].copy_from_slice(&self.venti_score);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < BLOB_BINDING_LEN {
            return Err(MigWireError::BufferTooSmall { needed: BLOB_BINDING_LEN, got: buf.len() });
        }
        if buf.len() > BLOB_BINDING_LEN {
            return Err(MigWireError::TrailingBytes(buf.len() - BLOB_BINDING_LEN));
        }
        if buf[0..4] != BLOB_BINDING_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let flags = buf[17];
        if (flags & !BLOB_FLAG_KNOWN) != 0 {
            return Err(MigWireError::UnknownFlags(flags as u32));
        }
        check_all_zero(&buf[18..20])?;
        check_all_zero(&buf[28..32])?;
        let usage = match buf[16] {
            BLOB_USAGE_MAPPABLE => BlobUsage::HostMappableStaging,
            BLOB_USAGE_SHAREABLE => BlobUsage::DeviceRenderTarget,
            other => return Err(MigWireError::UnknownFlags(other as u32)),
        };
        let mut venti_score = [0u8; 32];
        venti_score.copy_from_slice(&buf[32..64]);
        let binding = Self {
            old_res_id: read_u32_le(buf, 4),
            byte_size: read_u64_le(buf, 8),
            usage,
            wsys_surface_id: read_u32_le(buf, 20),
            slot_id: read_u32_le(buf, 24),
            venti_score,
        };
        let has_score = binding.has_venti_score();
        if (flags & BLOB_FLAG_VENTI_SCORE != 0) != has_score {
            return Err(if has_score {
                MigWireError::UnexpectedVentiScore
            } else {
                MigWireError::MissingVentiScore
            });
        }
        if (flags & BLOB_FLAG_RIO_SURFACE != 0) != (binding.wsys_surface_id != 0) {
            return Err(MigWireError::InvalidWsysSurface);
        }
        binding.validate()?;
        Ok(binding)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.old_res_id == 0 {
            return Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 });
        }
        if self.byte_size == 0 || (self.byte_size & 0xFFF) != 0 {
            return Err(MigWireError::UnalignedLength(self.byte_size as u32));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Destination resource remapping
// ---------------------------------------------------------------------------

/// The userland mirror of `#G`'s `GpuResRemapTable`: deterministic
/// `old_res_id -> new_res_id` translation plus the `rio` surface rebinding
/// records needed by `ExternalVenusSurface`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GpuResRemapTable {
    old_to_new: BTreeMap<GpuResId, GpuResId>,
    wsys: BTreeMap<GpuResId, u32>,
}

impl GpuResRemapTable {
    pub fn new() -> Self {
        Self { old_to_new: BTreeMap::new(), wsys: BTreeMap::new() }
    }

    pub fn insert(
        &mut self,
        old_res_id: GpuResId,
        new_res_id: GpuResId,
    ) -> Result<(), MigWireError> {
        if old_res_id == 0 || new_res_id == 0 {
            return Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 });
        }
        self.old_to_new.insert(old_res_id, new_res_id);
        Ok(())
    }

    pub fn resolve(&self, client_res_id: GpuResId) -> GpuResId {
        if self.old_to_new.is_empty() {
            return client_res_id;
        }
        self.old_to_new.get(&client_res_id).copied().unwrap_or(client_res_id)
    }

    pub fn get(&self, old_res_id: GpuResId) -> Option<GpuResId> {
        self.old_to_new.get(&old_res_id).copied()
    }

    pub fn bind_wsys(&mut self, old_res_id: GpuResId, wsys_surface_id: u32) {
        self.wsys.insert(old_res_id, wsys_surface_id);
    }

    pub fn wsys_for(&self, old_res_id: GpuResId) -> Option<u32> {
        self.wsys.get(&old_res_id).copied()
    }

    pub fn len(&self) -> usize {
        self.old_to_new.len()
    }

    pub fn is_empty(&self) -> bool {
        self.old_to_new.is_empty()
    }

    pub fn clear(&mut self) {
        self.old_to_new.clear();
        self.wsys.clear();
    }
}

// ---------------------------------------------------------------------------
// The self-pruning shadow creation log
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct LiveCreationEntry {
    seq: u64,
    cmd_kind: VenusCmdKind,
    object_handle_id: u64,
    payload: Vec<u8>,
}

impl LiveCreationEntry {
    fn padded_payload_len(&self) -> usize {
        align_up_8(self.payload.len()).unwrap_or(usize::MAX)
    }

    fn wire_len(&self) -> usize {
        VenusReplayRecordHdr::LEN + self.padded_payload_len()
    }
}

/// The live Vulkan object-creation set for one `#G` context.
pub struct VenusShadowLog {
    next_seq: u64,
    entries: Vec<LiveCreationEntry>,
    live_payload_bytes: usize,
}

impl Default for VenusShadowLog {
    fn default() -> Self {
        Self::new()
    }
}

impl VenusShadowLog {
    pub const fn new() -> Self {
        Self { next_seq: 1, entries: Vec::new(), live_payload_bytes: 0 }
    }

    pub fn live_object_count(&self) -> usize {
        self.entries.len()
    }

    pub fn live_payload_bytes(&self) -> usize {
        self.live_payload_bytes
    }

    pub fn head_seq(&self) -> u64 {
        self.entries.first().map_or(0, |entry| entry.seq)
    }

    pub fn tail_seq(&self) -> u64 {
        self.entries.last().map_or(0, |entry| entry.seq)
    }

    /// Append (or replace by handle) one creation record.  Re-recording the
    /// same client object handle is idempotent: the stale entry is pruned
    /// before the new one takes a fresh sequence number.
    pub fn record_create(
        &mut self,
        cmd_kind: VenusCmdKind,
        object_handle_id: u64,
        venus_wire_pkt: &[u8],
    ) -> Result<(), MigWireError> {
        let padded =
            align_up_8(venus_wire_pkt.len()).ok_or(MigWireError::UnalignedLength(u32::MAX))?;
        let rec_bytes = VenusReplayRecordHdr::LEN.checked_add(padded).ok_or(
            MigWireError::CountExceedsCeiling { count: u32::MAX, max: MAX_VENUS_REPLAY_BYTES },
        )?;
        let replaced_bytes = self
            .entries
            .iter()
            .find(|entry| entry.object_handle_id == object_handle_id)
            .map_or(0, LiveCreationEntry::wire_len);
        let projected =
            self.live_payload_bytes.saturating_sub(replaced_bytes).checked_add(rec_bytes).ok_or(
                MigWireError::CountExceedsCeiling { count: u32::MAX, max: MAX_VENUS_REPLAY_BYTES },
            )?;
        let total = VenusReplayHeader::LEN.checked_add(projected).ok_or(
            MigWireError::CountExceedsCeiling { count: u32::MAX, max: MAX_VENUS_REPLAY_BYTES },
        )?;
        if total > MAX_VENUS_REPLAY_BYTES as usize {
            return Err(MigWireError::CountExceedsCeiling {
                count: u32::try_from(projected).unwrap_or(u32::MAX),
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        self.on_destroy_object(object_handle_id);

        let seq = self.next_seq;
        self.next_seq += 1;
        self.live_payload_bytes = projected;
        self.entries.push(LiveCreationEntry {
            seq,
            cmd_kind,
            object_handle_id,
            payload: Vec::from(venus_wire_pkt),
        });
        Ok(())
    }

    /// Record one blob binding; `old_res_id` doubles as the pruning handle.
    pub fn record_blob_binding(&mut self, binding: &BlobBinding) -> Result<(), MigWireError> {
        let payload = binding.encode()?;
        self.record_create(VenusCmdKind::AllocateAndBindBlob, binding.old_res_id as u64, &payload)
    }

    /// Prune a destroyed Vulkan handle (`vkDestroy*` / `vkFreeMemory`).
    pub fn on_destroy_object(&mut self, object_handle_id: u64) -> bool {
        let Some(index) =
            self.entries.iter().position(|entry| entry.object_handle_id == object_handle_id)
        else {
            return false;
        };
        let removed = self.entries.remove(index);
        self.live_payload_bytes = self.live_payload_bytes.saturating_sub(removed.wire_len());
        true
    }

    pub fn serialized_len(&self) -> usize {
        VenusReplayHeader::LEN + self.live_payload_bytes
    }

    /// Serialize the canonical image in creation order.
    pub fn serialize_into_shm(&self, out_shm: &mut [u8]) -> Result<usize, MigWireError> {
        let total_needed = self.serialized_len();
        if out_shm.len() < total_needed {
            return Err(MigWireError::BufferTooSmall { needed: total_needed, got: out_shm.len() });
        }
        let hdr = VenusReplayHeader {
            record_count: self.entries.len() as u32,
            payload_byte_len: self.live_payload_bytes as u32,
            head_seq: self.head_seq(),
            tail_seq: self.tail_seq(),
        };
        hdr.encode(&mut out_shm[..VenusReplayHeader::LEN])?;

        let mut cursor = VenusReplayHeader::LEN;
        for entry in &self.entries {
            let rec_hdr = VenusReplayRecordHdr {
                cmd_kind: entry.cmd_kind,
                object_handle_id: entry.object_handle_id,
                venus_pkt_len: entry.payload.len() as u32,
            };
            rec_hdr.encode(&mut out_shm[cursor..cursor + VenusReplayRecordHdr::LEN])?;
            cursor += VenusReplayRecordHdr::LEN;
            let raw_len = entry.payload.len();
            out_shm[cursor..cursor + raw_len].copy_from_slice(&entry.payload);
            let padded_len = align_up_8(raw_len).unwrap_or(raw_len);
            out_shm[cursor + raw_len..cursor + padded_len].fill(0);
            cursor += padded_len;
        }
        debug_assert_eq!(cursor, total_needed);
        Ok(cursor)
    }

    pub fn serialize(&self) -> Result<Vec<u8>, MigWireError> {
        let mut out = alloc::vec![0u8; self.serialized_len()];
        let written = self.serialize_into_shm(&mut out)?;
        out.truncate(written);
        Ok(out)
    }

    /// Parse a serialized `R9VENUS1` image back into a live log.
    pub fn decode(bytes: &[u8]) -> Result<Self, MigWireError> {
        let hdr = VenusReplayHeader::decode(bytes)?;
        let expected = VenusReplayHeader::LEN + hdr.payload_byte_len as usize;
        if bytes.len() < expected {
            return Err(MigWireError::BufferTooSmall { needed: expected, got: bytes.len() });
        }
        let mut log = Self::new();
        let mut cursor = VenusReplayHeader::LEN;
        for index in 0..hdr.record_count as usize {
            let hdr_end = cursor
                .checked_add(VenusReplayRecordHdr::LEN)
                .ok_or(MigWireError::BufferTooSmall { needed: usize::MAX, got: expected })?;
            if hdr_end > expected {
                return Err(MigWireError::BufferTooSmall { needed: hdr_end, got: expected });
            }
            let rec = VenusReplayRecordHdr::decode(&bytes[cursor..hdr_end])?;
            cursor = hdr_end;
            let raw_len = rec.venus_pkt_len as usize;
            let padded_len =
                align_up_8(raw_len).ok_or(MigWireError::UnalignedLength(rec.venus_pkt_len))?;
            let rec_end = cursor
                .checked_add(padded_len)
                .ok_or(MigWireError::BufferTooSmall { needed: usize::MAX, got: expected })?;
            if rec_end > expected {
                return Err(MigWireError::BufferTooSmall { needed: rec_end, got: expected });
            }
            check_all_zero(&bytes[cursor + raw_len..rec_end])?;
            let payload = Vec::from(&bytes[cursor..cursor + raw_len]);
            cursor = rec_end;
            let seq = hdr.head_seq.checked_add(index as u64).ok_or(
                MigWireError::CountExceedsCeiling {
                    count: hdr.record_count,
                    max: u32::MAX,
                },
            )?;
            log.live_payload_bytes += VenusReplayRecordHdr::LEN + padded_len;
            log.entries.push(LiveCreationEntry {
                seq,
                cmd_kind: rec.cmd_kind,
                object_handle_id: rec.object_handle_id,
                payload,
            });
        }
        if cursor != expected {
            return Err(MigWireError::TrailingBytes(expected - cursor));
        }
        if bytes.len() > expected {
            return Err(MigWireError::TrailingBytes(bytes.len() - expected));
        }
        log.next_seq = log.tail_seq().saturating_add(1).max(1);
        Ok(log)
    }
}

// ---------------------------------------------------------------------------
// Replay onto a fresh destination context
// ---------------------------------------------------------------------------

/// Everything a destination must report when replaying an `R9VENUS1` ring.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReplayStats {
    pub records_replayed: usize,
    pub blob_bindings: usize,
    pub venti_weights: usize,
    pub wsys_bindings: usize,
    pub weight_bytes_skipped: u64,
    pub mutable_blob_bytes: u64,
    pub last_fence: Option<FenceId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReplayError {
    Wire(MigWireError),
    Transport(VenusError),
    MissingRemap { old_res_id: GpuResId },
}

impl From<MigWireError> for ReplayError {
    fn from(error: MigWireError) -> Self {
        Self::Wire(error)
    }
}

impl From<VenusError> for ReplayError {
    fn from(error: VenusError) -> Self {
        Self::Transport(error)
    }
}

impl core::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Wire(error) => write!(f, "r9-venus: replay wire error: {error:?}"),
            Self::Transport(error) => write!(f, "r9-venus: replay transport error: {error}"),
            Self::MissingRemap { old_res_id } => {
                write!(f, "r9-venus: no destination remap for resource {old_res_id}")
            }
        }
    }
}

/// The pluggable destination-side Venti/DRAM CAS reader.  Rehydrating a
/// weight never touches the migration stream: the resolver reads the block
/// identified by its 32-byte BLAKE3 score from the target's local cache.
pub trait VentiWeightResolver {
    fn rehydrate(
        &mut self,
        score: &[u8; 32],
        byte_size: u64,
        new_res_id: GpuResId,
    ) -> Result<(), VenusError>;
}

/// A resolver for rings that are known to hold no Venti weights.
pub struct RejectVentiWeights;

impl VentiWeightResolver for RejectVentiWeights {
    fn rehydrate(
        &mut self,
        _score: &[u8; 32],
        _byte_size: u64,
        _new_res_id: GpuResId,
    ) -> Result<(), VenusError> {
        Err(VenusError::Unsupported)
    }
}

impl VenusShadowLog {
    /// Replay every creation record onto `ctx`.  Generic creation packets
    /// are queued verbatim and fenced once; blob bindings resolve through
    /// `remap`, and Venti-tagged bindings are rehydrated through `resolver`
    /// with zero payload bytes on the wire.
    pub fn replay_into<T: GpuTransport, R: VentiWeightResolver>(
        &self,
        ctx: &GpuContext<T>,
        remap: &mut GpuResRemapTable,
        resolver: &mut R,
    ) -> Result<ReplayStats, ReplayError> {
        let mut stats = ReplayStats::default();
        let mut queued_commands = false;
        for entry in &self.entries {
            match entry.cmd_kind {
                VenusCmdKind::AllocateAndBindBlob => {
                    let binding = BlobBinding::decode(&entry.payload)?;
                    stats.blob_bindings += 1;
                    let new_res_id = remap
                        .get(binding.old_res_id)
                        .ok_or(ReplayError::MissingRemap { old_res_id: binding.old_res_id })?;
                    if binding.has_venti_score() {
                        resolver.rehydrate(&binding.venti_score, binding.byte_size, new_res_id)?;
                        stats.venti_weights += 1;
                        stats.weight_bytes_skipped =
                            stats.weight_bytes_skipped.saturating_add(binding.byte_size);
                    } else {
                        stats.mutable_blob_bytes =
                            stats.mutable_blob_bytes.saturating_add(binding.byte_size);
                    }
                    if binding.wsys_surface_id != 0 {
                        ctx.bind_wsys_surface(new_res_id, binding.wsys_surface_id)?;
                        remap.bind_wsys(binding.old_res_id, binding.wsys_surface_id);
                        stats.wsys_bindings += 1;
                    }
                }
                _ => {
                    ctx.submit_replay_bytes(&entry.payload)?;
                    stats.records_replayed += 1;
                    queued_commands = true;
                }
            }
        }
        if queued_commands {
            let fence = ctx.flush_and_signal_fence()?;
            ctx.wait_fence(fence)?;
            stats.last_fence = Some(fence);
        }
        Ok(stats)
    }
}
