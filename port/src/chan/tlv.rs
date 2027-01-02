//! tlv — the `ExtMask` bits and the `ExtTLVs` record parser (WIRE-02, D-11,
//! D-12, D-27, P1).
//!
//! # The record format (P1)
//!
//! Each extension record is `type[1] reserved[1] len[2] value[len] padding`, all
//! multi-byte fields little-endian:
//!
//! | bytes | field |
//! |-------|-------|
//! | 1 | `type`: the `ExtMask` bit index, 0 to 15 |
//! | 1 | `reserved`: zero |
//! | 2 | `len`: the value length in bytes, unpadded, little-endian |
//! | `len` | the value |
//! | 0 to 7 | zero padding so the record is a multiple of 8 bytes |
//!
//! # 64-bit alignment
//!
//! "64-bit aligned" means each record is a multiple of 8 bytes measured from
//! the start of the TLV area.  The area starts at packet offset 28, which is
//! not a multiple of 8; that does not matter, because [`parse`] borrows the
//! bytes and reads fields with `from_le_bytes` — no alignment cast and no
//! allocation.
//!
//! # The value layouts
//!
//! - `EXT_DEADLINE`: 8 bytes, a little-endian nanosecond deadline.
//! - `EXT_CAP_TOKEN`: 32 bytes, the per-user capability token (D-11; its only
//!   meaning).
//! - `EXT_QID_VOLATILITY`: `class[1] lease_gen[8] granted_mode[1]`.  `class` is
//!   exactly one of 0x20, 0x40, 0x80 (D-27) and is never related to
//!   `dat::Qid`'s type byte.
//! - `EXT_STREAM_PRIO`: 4 bytes, `tier << 30 | credit` ([`stream_prio_parts`]).
//! - `EXT_OBINARY`: 0 bytes; the record's presence is the marker.
//! - `EXT_STATELESS_CAP`: 20-byte capability body and 16-byte tag (RFC §5.2).
//! - `EXT_BULK_LAYOUT`: 8-byte header plus 1..=8 stored lengths (`ds::bulk`).
//! - `EXT_LEASE_FENCE`: `client_id[4] lease_generation[8]` (12 bytes).
//!
//! # The rules (P1)
//!
//! Records appear in ascending `type` order, each type at most once, and the
//! set of record types equals the set bits of `ExtMask` exactly.  `len` is
//! fixed for types 0..=5, 7 and 8 (8, 32, 10, 4, 0, 36, 12, 24). `reserved`
//! and every padding byte are zero, and the area is consumed exactly.
//!
//! Unknown mandatory bits (0–7) fail the parse; bit 7 is the typed
//! `EXT_LEASE_FENCE` record (P5A). Unknown advisory records (9–15) still
//! undergo framing checks before their values are skipped; bit 8 is the typed
//! `EXT_SACK_NACK` record.

use alloc::vec::Vec;
use ds::bulk::{Layout, MAX_CHUNKS};

use super::{
    EXT_ADVISORY_MASK, EXT_BULK_LAYOUT, EXT_CAP_TOKEN, EXT_DEADLINE, EXT_KNOWN, EXT_LEASE_FENCE,
    EXT_MANDATORY_MASK, EXT_MIGRATION_TICKET, EXT_OBINARY, EXT_OPERATION_ID, EXT_PAGE_MANIFEST,
    EXT_QID_VOLATILITY, EXT_RESUME_SELECTOR, EXT_SACK_NACK, EXT_STATELESS_CAP, EXT_STREAM_PRIO,
};

/// The fixed record header length: `type[1] reserved[1] len[2]`.
pub const TLV_HEADER_LEN: usize = 4;

/// `EXT_DEADLINE`'s fixed value length (P1).
pub const LEN_DEADLINE: usize = 8;
/// `EXT_CAP_TOKEN`'s fixed value length (P1, D-11).
pub const LEN_CAP_TOKEN: usize = 32;
/// `EXT_QID_VOLATILITY`'s fixed value length: `class[1] lease_gen[8] mode[1]`.
pub const LEN_QID_VOLATILITY: usize = 10;
/// `EXT_STREAM_PRIO`'s fixed value length (P1).
pub const LEN_STREAM_PRIO: usize = 4;
/// `EXT_OBINARY`'s fixed value length: the record carries no value.
pub const LEN_OBINARY: usize = 0;
/// `EXT_STATELESS_CAP`'s fixed value length (DIST-13, RFC §5.2).
pub const LEN_STATELESS_CAP: usize = 36;
/// `EXT_RESUME_SELECTOR`'s fixed value length (OD-12): opaque 32-byte selector.
pub const LEN_RESUME_SELECTOR: usize = 32;
/// Padded `EXT_RESUME_SELECTOR` TLV record length (40 bytes).
pub const RECORD_RESUME_SELECTOR: usize = record_len(LEN_RESUME_SELECTOR);
/// `EXT_OPERATION_ID`'s fixed 16-byte value length.
pub const LEN_OPERATION_ID: usize = 16;
/// Padded `EXT_OPERATION_ID` TLV record length (24 bytes).
pub const RECORD_OPERATION_ID: usize = record_len(LEN_OPERATION_ID);
/// `EXT_MIGRATION_TICKET`'s fixed value length (`R9DSMIG\0`, 385 bytes).
pub const LEN_MIGRATION_TICKET: usize = r9_domstate::record::MIGRATION_LEN;
/// Padded `EXT_MIGRATION_TICKET` TLV record length.
pub const RECORD_MIGRATION_TICKET: usize = record_len(LEN_MIGRATION_TICKET);

/// The locked `EXT_SACK_NACK` (bit 8) 24-byte value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SackNack {
    /// Highest contiguous acknowledged BulkPage sequence, or `u64::MAX`.
    pub cum_ack_seq: u64,
    /// 64-bit selective acknowledgement bitmap relative to `ack_floor`.
    pub sack_bitmap: u64,
    /// Asserted missing sequence, or `u64::MAX` when no NACK is asserted.
    pub nack_seq: u64,
}

/// `EXT_SACK_NACK` value length in bytes.
pub const LEN_SACK_NACK: usize = 24;
/// Padded `EXT_SACK_NACK` TLV record length (header plus 24-byte value).
pub const RECORD_SACK_NACK: usize = record_len(LEN_SACK_NACK);

/// `EXT_PAGE_MANIFEST` fixed header length.
pub const LEN_PAGE_MANIFEST_HEADER: usize = 32;
/// `EXT_PAGE_MANIFEST` entry length (`valid_len[4] page_blake3[32]`).
pub const LEN_PAGE_MANIFEST_ENTRY: usize = 36;
/// Maximum page-manifest entries per advisory record.
pub const MAX_PAGE_MANIFEST_ENTRIES: usize = 8;
/// Maximum `EXT_PAGE_MANIFEST` value length (`32 + 36 * 8`).
pub const LEN_PAGE_MANIFEST_MAX: usize = LEN_PAGE_MANIFEST_HEADER + LEN_PAGE_MANIFEST_ENTRY * MAX_PAGE_MANIFEST_ENTRIES;
/// Minimum `EXT_PAGE_MANIFEST` value length (`32 + 36 * 1`).
pub const LEN_PAGE_MANIFEST_MIN: usize = LEN_PAGE_MANIFEST_HEADER + LEN_PAGE_MANIFEST_ENTRY;
/// Worst-case padded `EXT_PAGE_MANIFEST` TLV record length (328 bytes).
pub const RECORD_PAGE_MANIFEST_WORST: usize = record_len(LEN_PAGE_MANIFEST_MAX);

/// One page-manifest entry: authoritative valid prefix and canonical digest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageManifestEntry {
    /// Authoritative valid prefix length (`1..=4096`).
    pub valid_len: u32,
    /// `BLAKE3(plaintext[..valid_len] || zeroes[valid_len..4096])`.
    pub page_blake3: [u8; 32],
}

/// The locked advisory `EXT_PAGE_MANIFEST` (bit 9) value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageManifest {
    /// Authority that authenticated the manifest.
    pub authority_id: u32,
    /// Object qid path.
    pub qid_path: u64,
    /// Object qid version.
    pub qid_vers: u32,
    /// First logical page index covered by [`Self::entries`].
    pub first_page_index: u64,
    /// Contiguous entries; only `entries[..count]` are meaningful.
    pub entries: [PageManifestEntry; MAX_PAGE_MANIFEST_ENTRIES],
    /// Number of entries (`1..=8` when valid).
    pub count: u8,
}

impl PageManifest {
    /// Build a manifest from 1..=8 contiguous entries.
    pub fn from_entries(
        authority_id: u32,
        qid_path: u64,
        qid_vers: u32,
        first_page_index: u64,
        entries: &[PageManifestEntry],
    ) -> Option<PageManifest> {
        if !(1..=MAX_PAGE_MANIFEST_ENTRIES).contains(&entries.len()) {
            return None;
        }
        first_page_index.checked_add(entries.len() as u64)?;
        let mut out = PageManifest {
            authority_id,
            qid_path,
            qid_vers,
            first_page_index,
            entries: [PageManifestEntry::default(); MAX_PAGE_MANIFEST_ENTRIES],
            count: entries.len() as u8,
        };
        for (slot, entry) in out.entries.iter_mut().zip(entries) {
            if !(1..=crate::chan::PAGE_LEN as u32).contains(&entry.valid_len) {
                return None;
            }
            *slot = *entry;
        }
        Some(out)
    }

    /// The active entries (`1..=8` for a valid manifest).
    pub fn entries(&self) -> &[PageManifestEntry] {
        let count = (self.count as usize).min(MAX_PAGE_MANIFEST_ENTRIES);
        &self.entries[..count]
    }

    /// The unpadded value length (`32 + 36 * count`).
    pub fn value_len(&self) -> usize {
        LEN_PAGE_MANIFEST_HEADER + LEN_PAGE_MANIFEST_ENTRY * self.entries().len()
    }

    /// Encode the exact little-endian value, or `None` for an invalid manifest.
    pub fn encode_value(&self) -> Option<Vec<u8>> {
        let count = self.count as usize;
        if !(1..=MAX_PAGE_MANIFEST_ENTRIES).contains(&count) {
            return None;
        }
        if self.first_page_index.checked_add(count as u64).is_none() {
            return None;
        }
        let mut out = Vec::with_capacity(LEN_PAGE_MANIFEST_HEADER + LEN_PAGE_MANIFEST_ENTRY * count);
        out.push(1);
        out.push(0);
        out.extend_from_slice(&self.authority_id.to_le_bytes());
        out.extend_from_slice(&self.qid_path.to_le_bytes());
        out.extend_from_slice(&self.qid_vers.to_le_bytes());
        out.extend_from_slice(&self.first_page_index.to_le_bytes());
        out.extend_from_slice(&(count as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(LEN_PAGE_MANIFEST_HEADER as u16).to_le_bytes());
        for entry in &self.entries[..count] {
            if !(1..=crate::chan::PAGE_LEN as u32).contains(&entry.valid_len) {
                return None;
            }
            out.extend_from_slice(&entry.valid_len.to_le_bytes());
            out.extend_from_slice(&entry.page_blake3);
        }
        Some(out)
    }

    /// Strictly decode and validate a manifest value.
    pub fn from_value(value: &[u8]) -> crate::Result<PageManifest> {
        if value.len() < LEN_PAGE_MANIFEST_MIN || value.len() > LEN_PAGE_MANIFEST_MAX {
            return Err("chan: tlv page manifest wrong value length");
        }
        if value[0] != 1 {
            return Err("chan: tlv page manifest unsupported version");
        }
        if value[1] != 0 {
            return Err("chan: tlv page manifest nonzero flags");
        }
        let authority_id = u32::from_le_bytes(value[2..6].try_into().expect("4"));
        let qid_path = u64::from_le_bytes(value[6..14].try_into().expect("8"));
        let qid_vers = u32::from_le_bytes(value[14..18].try_into().expect("4"));
        let first_page_index = u64::from_le_bytes(value[18..26].try_into().expect("8"));
        let count = u16::from_le_bytes(value[26..28].try_into().expect("2")) as usize;
        if !(1..=MAX_PAGE_MANIFEST_ENTRIES).contains(&count) {
            return Err("chan: tlv page manifest entry count out of range");
        }
        if value.len() != LEN_PAGE_MANIFEST_HEADER + LEN_PAGE_MANIFEST_ENTRY * count {
            return Err("chan: tlv page manifest length disagrees with entry count");
        }
        if u16::from_le_bytes(value[28..30].try_into().expect("2")) != 0 {
            return Err("chan: tlv page manifest nonzero reserved field");
        }
        if u16::from_le_bytes(value[30..32].try_into().expect("2")) != LEN_PAGE_MANIFEST_HEADER as u16 {
            return Err("chan: tlv page manifest wrong header_len");
        }
        if first_page_index.checked_add(count as u64).is_none() {
            return Err("chan: tlv page manifest page index overflow");
        }
        let mut entries = [PageManifestEntry::default(); MAX_PAGE_MANIFEST_ENTRIES];
        for (i, slot) in entries.iter_mut().take(count).enumerate() {
            let at = LEN_PAGE_MANIFEST_HEADER + i * LEN_PAGE_MANIFEST_ENTRY;
            let valid_len = u32::from_le_bytes(value[at..at + 4].try_into().expect("4"));
            if !(1..=crate::chan::PAGE_LEN as u32).contains(&valid_len) {
                return Err("chan: tlv page manifest valid_len out of range");
            }
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&value[at + 4..at + 36]);
            *slot = PageManifestEntry { valid_len, page_blake3: digest };
        }
        Ok(PageManifest {
            authority_id,
            qid_path,
            qid_vers,
            first_page_index,
            entries,
            count: count as u8,
        })
    }
}

impl SackNack {
    /// Encode the exact 24-byte little-endian value.
    pub fn to_bytes(self) -> [u8; LEN_SACK_NACK] {
        let mut out = [0u8; LEN_SACK_NACK];
        out[0..8].copy_from_slice(&self.cum_ack_seq.to_le_bytes());
        out[8..16].copy_from_slice(&self.sack_bitmap.to_le_bytes());
        out[16..24].copy_from_slice(&self.nack_seq.to_le_bytes());
        out
    }

    /// Decode the exact 24-byte little-endian value.
    pub fn from_bytes(bytes: &[u8; LEN_SACK_NACK]) -> SackNack {
        SackNack {
            cum_ack_seq: u64::from_le_bytes(bytes[0..8].try_into().expect("8")),
            sack_bitmap: u64::from_le_bytes(bytes[8..16].try_into().expect("8")),
            nack_seq: u64::from_le_bytes(bytes[16..24].try_into().expect("8")),
        }
    }
}

/// The locked `EXT_LEASE_FENCE` (bit 7) 12-byte value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseFence {
    /// The authenticated pooled-client context asserted by the sender.
    pub client_id: u32,
    /// The lease generation bound to the drained write batch.
    pub lease_generation: u64,
}

/// `EXT_LEASE_FENCE` value length in bytes.
pub const LEN_LEASE_FENCE: usize = 12;
/// Padded `EXT_LEASE_FENCE` TLV record length (header plus 12-byte value).
pub const RECORD_LEASE_FENCE: usize = record_len(LEN_LEASE_FENCE);

impl LeaseFence {
    /// Encode the exact 12-byte little-endian value.
    pub fn to_bytes(self) -> [u8; LEN_LEASE_FENCE] {
        let mut out = [0u8; LEN_LEASE_FENCE];
        out[0..4].copy_from_slice(&self.client_id.to_le_bytes());
        out[4..12].copy_from_slice(&self.lease_generation.to_le_bytes());
        out
    }

    /// Decode the exact 12-byte little-endian value.
    pub fn from_bytes(bytes: &[u8; LEN_LEASE_FENCE]) -> LeaseFence {
        LeaseFence {
            client_id: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            lease_generation: u64::from_le_bytes(bytes[4..12].try_into().expect("8")),
        }
    }
}

/// The `EXT_QID_VOLATILITY` value: the volatility class, the lease generation
/// and the granted mode (D-27).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QidVolatility {
    /// `QTIMMUTABLE` 0x20, `QTLEASED` 0x40 or `QTVOLATILE` 0x80 (D-27).
    pub class: u8,
    /// The lease epoch.
    pub lease_gen: u64,
    /// 0 none, 1 shared read, 2 exclusive write (RFC section 4.4).
    pub granted_mode: u8,
}

/// The exact authenticated extension area of one frame, preserved across
/// sealed/local adapters that otherwise reconstruct a plain 9P frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireExtensions {
    /// The authenticated `ExtMask`.
    pub mask: u16,
    /// The exact authenticated TLV bytes, already padding-checked.
    pub tlvs: alloc::vec::Vec<u8>,
}

impl WireExtensions {
    /// True when no extension is present.
    pub fn is_empty(&self) -> bool {
        self.mask == 0 && self.tlvs.is_empty()
    }

    /// Parse the preserved area with the normal strict TLV parser.
    pub fn parse(&self) -> crate::Result<Exts<'_>> {
        parse(self.mask, &self.tlvs)
    }

    /// The preserved `EXT_RESUME_SELECTOR` value, when present.
    pub fn resume_selector(&self) -> crate::Result<Option<[u8; LEN_RESUME_SELECTOR]>> {
        Ok(self.parse()?.resume_selector.copied())
    }
}

/// The extension values a packet carries, borrowed from the parsed TLV area.
///
/// Both the 32-byte token and the 36-byte capability borrow the input area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exts<'a> {
    /// `EXT_DEADLINE`: an 8-byte nanosecond deadline.
    pub deadline: Option<u64>,
    /// `EXT_CAP_TOKEN`: the 32-byte per-user token.
    pub cap_token: Option<&'a [u8; LEN_CAP_TOKEN]>,
    /// `EXT_QID_VOLATILITY`: the volatility class record.
    pub qid_volatility: Option<QidVolatility>,
    /// `EXT_STREAM_PRIO`: `tier << 30 | credit`.
    pub stream_prio: Option<u32>,
    /// `EXT_OBINARY`: the binary-open marker.
    pub obinary: bool,
    /// Non-TLV framing hint: set `FrameFlags::SOFT_MOUNT` on the sealed or
    /// local extended request header.
    pub soft_mount: bool,
    /// `EXT_STATELESS_CAP`: the 36-byte capability (RFC §5.2).
    pub stateless_cap: Option<&'a [u8; LEN_STATELESS_CAP]>,
    /// Derived by the transport from logical data on send.
    pub bulk_layout: Option<Layout>,
    /// `EXT_SACK_NACK`: the typed P1 BulkPage acknowledgement record.
    pub sack_nack: Option<SackNack>,
    /// `EXT_PAGE_MANIFEST`: the locked P4A page-integrity manifest.
    pub page_manifest: Option<PageManifest>,
    /// `EXT_RESUME_SELECTOR`: the advisory 32-byte detached-session selector.
    pub resume_selector: Option<&'a [u8; LEN_RESUME_SELECTOR]>,
    /// `EXT_OPERATION_ID`: the advisory nonzero 16-byte operation ID.
    pub operation_id: Option<&'a [u8; LEN_OPERATION_ID]>,
    /// `EXT_MIGRATION_TICKET`: the advisory canonical 385-byte migration
    /// ticket carried with a certified `TRECLAIM(LIVE_SWAP)` batch.
    pub migration_ticket: Option<&'a [u8; LEN_MIGRATION_TICKET]>,
    /// `EXT_LEASE_FENCE`: the typed P5A write-batch generation fence.
    pub lease_fence: Option<LeaseFence>,
    /// The unknown advisory-zone bits whose records were skipped (RFC §4.5).
    pub skipped_advisory_mask: u16,
}

impl Exts<'_> {
    /// The `ExtMask` bits this value sets.
    pub fn mask(&self) -> u16 {
        let mut mask = 0;
        if self.deadline.is_some() {
            mask |= EXT_DEADLINE;
        }
        if self.cap_token.is_some() {
            mask |= EXT_CAP_TOKEN;
        }
        if self.qid_volatility.is_some() {
            mask |= EXT_QID_VOLATILITY;
        }
        if self.stream_prio.is_some() {
            mask |= EXT_STREAM_PRIO;
        }
        if self.obinary {
            mask |= EXT_OBINARY;
        }
        if self.stateless_cap.is_some() {
            mask |= EXT_STATELESS_CAP;
        }
        if self.bulk_layout.is_some() {
            mask |= EXT_BULK_LAYOUT;
        }
        if self.lease_fence.is_some() {
            mask |= EXT_LEASE_FENCE;
        }
        if self.sack_nack.is_some() {
            mask |= EXT_SACK_NACK;
        }
        if self.page_manifest.is_some() {
            mask |= EXT_PAGE_MANIFEST;
        }
        if self.resume_selector.is_some() {
            mask |= EXT_RESUME_SELECTOR;
        }
        if self.operation_id.is_some() {
            mask |= EXT_OPERATION_ID;
        }
        if self.migration_ticket.is_some() {
            mask |= EXT_MIGRATION_TICKET;
        }
        mask
    }

    /// The total padded length of this value's records.
    pub fn encoded_len(&self) -> usize {
        let mut len = 0;
        if self.deadline.is_some() {
            len += record_len(LEN_DEADLINE);
        }
        if self.cap_token.is_some() {
            len += record_len(LEN_CAP_TOKEN);
        }
        if self.qid_volatility.is_some() {
            len += record_len(LEN_QID_VOLATILITY);
        }
        if self.stream_prio.is_some() {
            len += record_len(LEN_STREAM_PRIO);
        }
        if self.obinary {
            len += record_len(LEN_OBINARY);
        }
        if self.stateless_cap.is_some() {
            len += record_len(LEN_STATELESS_CAP);
        }
        if let Some(layout) = self.bulk_layout {
            len += record_len(layout.value_len());
        }
        if self.lease_fence.is_some() {
            len += RECORD_LEASE_FENCE;
        }
        if self.sack_nack.is_some() {
            len += RECORD_SACK_NACK;
        }
        if let Some(manifest) = self.page_manifest {
            len += record_len(manifest.value_len());
        }
        if self.resume_selector.is_some() {
            len += RECORD_RESUME_SELECTOR;
        }
        if self.operation_id.is_some() {
            len += RECORD_OPERATION_ID;
        }
        if self.migration_ticket.is_some() {
            len += RECORD_MIGRATION_TICKET;
        }
        len
    }
}

/// The padded length of a record whose value is `value_len` bytes.
pub(super) const fn record_len(value_len: usize) -> usize {
    (TLV_HEADER_LEN + value_len).next_multiple_of(8)
}

/// The fixed value length, or `None` for variable-length or unknown records.
const fn fixed_value_len(bit: u16) -> Option<usize> {
    match bit {
        EXT_DEADLINE => Some(LEN_DEADLINE),
        EXT_CAP_TOKEN => Some(LEN_CAP_TOKEN),
        EXT_QID_VOLATILITY => Some(LEN_QID_VOLATILITY),
        EXT_STREAM_PRIO => Some(LEN_STREAM_PRIO),
        EXT_OBINARY => Some(LEN_OBINARY),
        EXT_STATELESS_CAP => Some(LEN_STATELESS_CAP),
        EXT_LEASE_FENCE => Some(LEN_LEASE_FENCE),
        EXT_SACK_NACK => Some(LEN_SACK_NACK),
        EXT_RESUME_SELECTOR => Some(LEN_RESUME_SELECTOR),
        EXT_OPERATION_ID => Some(LEN_OPERATION_ID),
        EXT_MIGRATION_TICKET => Some(LEN_MIGRATION_TICKET),
        _ => None,
    }
}

/// Parse the `ExtTLVs` area named by `mask` (WIRE-02, P1).
///
/// The parser borrows `area`: the capability values are references into it, so
/// nothing is allocated. The transport applies its lane's error policy.
pub fn parse(mask: u16, area: &[u8]) -> crate::Result<Exts<'_>> {
    if mask & EXT_MANDATORY_MASK & !EXT_KNOWN != 0 {
        return Err("chan: tlv unknown mandatory extension bit");
    }
    let mut exts = Exts::default();
    let mut pos = 0usize;
    let mut seen_mask = 0u16;
    let mut prev_type: Option<u8> = None;

    while pos < area.len() {
        let Some(header) = area.get(pos..pos + TLV_HEADER_LEN) else {
            return Err("chan: tlv trailing bytes");
        };
        let rec_type = header[0];
        let reserved = header[1];
        let len = u16::from_le_bytes([header[2], header[3]]) as usize;

        if reserved != 0 {
            return Err("chan: tlv nonzero reserved byte");
        }
        if rec_type >= 16 {
            return Err("chan: tlv record type outside 0..=15");
        }
        if let Some(prev) = prev_type {
            if rec_type == prev {
                return Err("chan: tlv duplicate record type");
            }
            if rec_type < prev {
                return Err("chan: tlv record type out of order");
            }
        }
        let rec_bit = 1u16 << rec_type;
        if rec_bit & mask == 0 {
            return Err("chan: tlv record type not in mask");
        }
        if fixed_value_len(rec_bit).is_some_and(|expected| len != expected) {
            return Err("chan: tlv wrong value length");
        }
        if rec_bit == EXT_PAGE_MANIFEST
            && !(LEN_PAGE_MANIFEST_MIN..=LEN_PAGE_MANIFEST_MAX).contains(&len)
        {
            return Err("chan: tlv page manifest wrong value length");
        }
        let padded = record_len(len);
        let Some(rec_end) = pos.checked_add(padded) else {
            return Err("chan: tlv record length overflow");
        };
        let Some(record) = area.get(pos..rec_end) else {
            return Err("chan: tlv record value truncated");
        };
        if record[TLV_HEADER_LEN + len..].iter().any(|&b| b != 0) {
            return Err("chan: tlv nonzero padding byte");
        }
        let value = &record[TLV_HEADER_LEN..TLV_HEADER_LEN + len];

        match rec_bit {
            EXT_DEADLINE => {
                if len != LEN_DEADLINE {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: [u8; LEN_DEADLINE] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                let budget = u64::from_le_bytes(bytes);
                if budget == 0 {
                    return Err("chan: tlv deadline is already expired");
                }
                exts.deadline = Some(budget);
            }
            EXT_CAP_TOKEN => {
                if len != LEN_CAP_TOKEN {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_CAP_TOKEN] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.cap_token = Some(bytes);
            }
            EXT_QID_VOLATILITY => {
                if len != LEN_QID_VOLATILITY {
                    return Err("chan: tlv wrong value length");
                }
                let class = value[0];
                if !matches!(class, 0x20 | 0x40 | 0x80) {
                    return Err("chan: tlv invalid volatility class");
                }
                exts.qid_volatility = Some(QidVolatility {
                    class,
                    lease_gen: u64::from_le_bytes(
                        value[1..9].try_into().expect("the lease generation is 8 bytes"),
                    ),
                    granted_mode: value[9],
                });
            }
            EXT_STREAM_PRIO => {
                if len != LEN_STREAM_PRIO {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: [u8; LEN_STREAM_PRIO] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.stream_prio = Some(u32::from_le_bytes(bytes));
            }
            EXT_OBINARY => {
                if len != LEN_OBINARY {
                    return Err("chan: tlv wrong value length");
                }
                exts.obinary = true;
            }
            EXT_STATELESS_CAP => {
                if len != LEN_STATELESS_CAP {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_STATELESS_CAP] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.stateless_cap = Some(bytes);
            }
            EXT_BULK_LAYOUT => {
                exts.bulk_layout = Some(Layout::parse(value).map_err(|_| "chan: bad bulk layout")?);
            }
            EXT_LEASE_FENCE => {
                if len != LEN_LEASE_FENCE {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_LEASE_FENCE] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.lease_fence = Some(LeaseFence::from_bytes(bytes));
            }
            EXT_SACK_NACK => {
                if len != LEN_SACK_NACK {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_SACK_NACK] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.sack_nack = Some(SackNack::from_bytes(bytes));
            }
            EXT_PAGE_MANIFEST => {
                exts.page_manifest = Some(PageManifest::from_value(value)?);
            }
            EXT_RESUME_SELECTOR => {
                if len != LEN_RESUME_SELECTOR {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_RESUME_SELECTOR] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.resume_selector = Some(bytes);
            }
            EXT_OPERATION_ID => {
                if len != LEN_OPERATION_ID {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_OPERATION_ID] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                if bytes.iter().all(|&b| b == 0) {
                    return Err("operation id required");
                }
                exts.operation_id = Some(bytes);
            }
            EXT_MIGRATION_TICKET => {
                if len != LEN_MIGRATION_TICKET {
                    return Err("chan: tlv wrong value length");
                }
                let bytes: &[u8; LEN_MIGRATION_TICKET] =
                    value.try_into().map_err(|_| "chan: tlv wrong value length")?;
                exts.migration_ticket = Some(bytes);
            }
            _ if rec_bit & EXT_ADVISORY_MASK != 0 => {
                exts.skipped_advisory_mask |= rec_bit;
            }
            _ => return Err("chan: tlv unknown mandatory extension bit"),
        }

        seen_mask |= rec_bit;
        prev_type = Some(rec_type);
        pos = rec_end;
    }
    if seen_mask != mask {
        if mask & !seen_mask != 0 {
            return Err("chan: tlv set bit has no record");
        }
        return Err("chan: tlv trailing bytes");
    }
    Ok(exts)
}

/// Whether a TLV parse error is an authenticated relative-deadline expiry.
pub fn is_deadline_expired_error(error: &str) -> bool {
    error == "chan: tlv deadline is already expired"
        || error == "chan: tlv deadline expired at this hop"
}

/// Subtract local residence nanoseconds from a relative `EXT_DEADLINE` record
/// before a proxy re-seals the frame (RFC §4.5).  Returns `u64::MAX` when the
/// frame carries no deadline, and refuses a record that would reach zero.
pub fn deduct_deadline(area: &mut [u8], mask: u16, elapsed_ns: u64) -> crate::Result<u64> {
    if mask & EXT_DEADLINE == 0 {
        return Ok(u64::MAX);
    }
    let mut pos = 0usize;
    while pos + TLV_HEADER_LEN <= area.len() {
        let rec_type = area[pos];
        let len = u16::from_le_bytes([area[pos + 2], area[pos + 3]]) as usize;
        let rec_len = record_len(len);
        if pos + rec_len > area.len() {
            return Err("chan: tlv truncated record");
        }
        if rec_type == EXT_DEADLINE.trailing_zeros() as u8 {
            if len != LEN_DEADLINE {
                return Err("chan: tlv wrong deadline length");
            }
            let mut bytes = [0u8; LEN_DEADLINE];
            bytes.copy_from_slice(&area[pos + TLV_HEADER_LEN..pos + TLV_HEADER_LEN + len]);
            let remaining = u64::from_le_bytes(bytes).saturating_sub(elapsed_ns);
            if remaining == 0 {
                return Err("chan: tlv deadline expired at this hop");
            }
            area[pos + TLV_HEADER_LEN..pos + TLV_HEADER_LEN + len]
                .copy_from_slice(&remaining.to_le_bytes());
            return Ok(remaining);
        }
        pos += rec_len;
    }
    Err("chan: tlv deadline bit set but no record")
}

/// Append the encoded records for `exts` to `out`, in ascending type order.
///
/// Each record is padded to a multiple of 8 bytes, so appending to an 8-aligned
/// area keeps every record aligned from the start of the area.
pub fn encode(exts: &Exts<'_>, out: &mut Vec<u8>) {
    if let Some(value) = exts.deadline {
        push_record(out, EXT_DEADLINE.trailing_zeros() as u8, &value.to_le_bytes());
    }
    if let Some(value) = exts.cap_token {
        push_record(out, EXT_CAP_TOKEN.trailing_zeros() as u8, value);
    }
    if let Some(value) = exts.qid_volatility {
        let mut bytes = [0u8; LEN_QID_VOLATILITY];
        bytes[0] = value.class;
        bytes[1..9].copy_from_slice(&value.lease_gen.to_le_bytes());
        bytes[9] = value.granted_mode;
        push_record(out, EXT_QID_VOLATILITY.trailing_zeros() as u8, &bytes);
    }
    if let Some(value) = exts.stream_prio {
        push_record(out, EXT_STREAM_PRIO.trailing_zeros() as u8, &value.to_le_bytes());
    }
    if exts.obinary {
        push_record(out, EXT_OBINARY.trailing_zeros() as u8, &[]);
    }
    if let Some(value) = exts.stateless_cap {
        push_record(out, EXT_STATELESS_CAP.trailing_zeros() as u8, value);
    }
    if let Some(layout) = exts.bulk_layout {
        let mut value = [0; 8 + 2 * MAX_CHUNKS];
        let n = layout.write(&mut value).expect("space for the largest bulk layout");
        push_record(out, EXT_BULK_LAYOUT.trailing_zeros() as u8, &value[..n]);
    }
    if let Some(lease_fence) = exts.lease_fence {
        push_record(out, EXT_LEASE_FENCE.trailing_zeros() as u8, &lease_fence.to_bytes());
    }
    if let Some(sack_nack) = exts.sack_nack {
        push_record(out, EXT_SACK_NACK.trailing_zeros() as u8, &sack_nack.to_bytes());
    }
    if let Some(manifest) = exts.page_manifest
        && let Some(value) = manifest.encode_value()
    {
        push_record(out, EXT_PAGE_MANIFEST.trailing_zeros() as u8, &value);
    }
    if let Some(selector) = exts.resume_selector {
        push_record(out, EXT_RESUME_SELECTOR.trailing_zeros() as u8, selector);
    }
    if let Some(operation_id) = exts.operation_id {
        push_record(out, EXT_OPERATION_ID.trailing_zeros() as u8, operation_id);
    }
    if let Some(ticket) = exts.migration_ticket {
        push_record(out, EXT_MIGRATION_TICKET.trailing_zeros() as u8, ticket);
    }
}

/// Append one record: `type[1] reserved[1] len[2] value padding`.
fn push_record(out: &mut Vec<u8>, type_index: u8, value: &[u8]) {
    let start = out.len();
    out.push(type_index);
    out.push(0);
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value);
    out.resize(start + record_len(value.len()), 0);
}

/// Split the `EXT_STREAM_PRIO` value into its 2-bit tier and 30-bit credit.
pub fn stream_prio_parts(value: u32) -> (u8, u32) {
    ((value >> 30) as u8, value & 0x3fff_ffff)
}

#[cfg(test)]
mod resume_selector_tests {
    use super::*;

    fn selector_record(rec_type: u8, reserved: u8, value: &[u8], pad_override: Option<u8>) -> Vec<u8> {
        let mut out = alloc::vec![rec_type, reserved];
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value);
        let padded = record_len(value.len());
        out.resize(padded, pad_override.unwrap_or(0));
        out
    }

    #[test]
    fn resume_selector_roundtrips_and_is_strict() {
        let sel = [0x5Au8; LEN_RESUME_SELECTOR];
        let mut area = Vec::new();
        let exts = Exts { resume_selector: Some(&sel), ..Exts::default() };
        encode(&exts, &mut area);
        assert_eq!(exts.mask(), EXT_RESUME_SELECTOR);
        assert_eq!(exts.encoded_len(), RECORD_RESUME_SELECTOR);
        assert_eq!(area.len(), RECORD_RESUME_SELECTOR);
        let parsed = parse(EXT_RESUME_SELECTOR, &area).expect("selector parses");
        assert_eq!(parsed.resume_selector, Some(&sel));
        assert_eq!(parsed.skipped_advisory_mask, 0);
        let wire = WireExtensions { mask: EXT_RESUME_SELECTOR, tlvs: area.clone() };
        assert_eq!(wire.resume_selector().expect("wire selector"), Some(sel));

        let bad_len_short = selector_record(10, 0, &[0x5A; 31], None);
        assert!(parse(EXT_RESUME_SELECTOR, &bad_len_short).is_err());
        let bad_len_long = selector_record(10, 0, &[0x5A; 33], None);
        assert!(parse(EXT_RESUME_SELECTOR, &bad_len_long).is_err());
        let reserved = selector_record(10, 1, &sel, None);
        assert!(parse(EXT_RESUME_SELECTOR, &reserved).is_err());
        let padding = selector_record(10, 0, &sel, Some(1));
        assert!(parse(EXT_RESUME_SELECTOR, &padding).is_err());
        let mut duplicate = area.clone();
        duplicate.extend_from_slice(&area);
        assert!(parse(EXT_RESUME_SELECTOR, &duplicate).is_err());
        let mut trailing = area.clone();
        trailing.push(0);
        assert!(parse(EXT_RESUME_SELECTOR, &trailing).is_err());
        assert!(parse(EXT_RESUME_SELECTOR, &area[..area.len() - 1]).is_err());
        assert!(parse(0, &area).is_err());

        // Out-of-order: deadline (type 0) must precede selector (type 10).
        let mut wrong_order = selector_record(10, 0, &sel, None);
        wrong_order.extend_from_slice(&selector_record(0, 0, &5_000_000u64.to_le_bytes(), None));
        assert!(parse(EXT_RESUME_SELECTOR | EXT_DEADLINE, &wrong_order).is_err());
        let mut ordered = selector_record(0, 0, &5_000_000u64.to_le_bytes(), None);
        ordered.extend_from_slice(&area);
        assert!(parse(EXT_RESUME_SELECTOR | EXT_DEADLINE, &ordered).is_ok());
    }

    #[test]
    fn resume_selector_wire_context_is_tattach_ranttach_only() {
        use crate::chan::wire::{check_header_with_features, Header};
        use crate::chan::{HEADER_LEN, HEADER_MAC_LEN};
        let ext_len = RECORD_RESUME_SELECTOR as u16;
        let size = (HEADER_LEN + RECORD_RESUME_SELECTOR + HEADER_MAC_LEN) as u32;
        let header = |typ: u8| Header {
            size,
            typ,
            tag: 1,
            flags: 0,
            fid_handle: [0; 8],
            seq: 1,
            ext_mask: EXT_RESUME_SELECTOR,
            ext_len,
        };
        assert!(check_header_with_features(&header(crate::chan::wire::TATTACH), size as usize, 0).is_ok());
        assert!(check_header_with_features(&header(crate::chan::wire::RATTACH), size as usize, 0).is_ok());
        for typ in [
            crate::chan::wire::TREAD,
            crate::chan::wire::TWRITE,
            crate::chan::wire::TSTAT,
            crate::chan::wire::TCLUNK,
        ] {
            assert!(check_header_with_features(&header(typ), size as usize, 0).is_err());
        }
    }
}
