//! The `9P2000.aead` `ExtMask` bits and `ExtTLVs` record codec.

use crate::fcall::{VolatilityClass, EXT_HEADER_LEN};

/// The mandatory ExtMask zone.
pub const EXT_MANDATORY_MASK: u16 = 0x00FF;
/// The advisory ExtMask zone.
pub const EXT_ADVISORY_MASK: u16 = 0xFF00;
/// `EXT_DEADLINE`: an 8-byte relative nanosecond budget.
pub const EXT_DEADLINE: u16 = 1 << 0;
/// `EXT_CAP_TOKEN`: the 32-byte capability token.
pub const EXT_CAP_TOKEN: u16 = 1 << 1;
/// `EXT_QID_VOLATILITY`: the volatility class record.
pub const EXT_QID_VOLATILITY: u16 = 1 << 2;
/// `EXT_STREAM_PRIO`: the stream priority record.
pub const EXT_STREAM_PRIO: u16 = 1 << 3;
/// `EXT_OBINARY`: the binary-open marker.
pub const EXT_OBINARY: u16 = 1 << 4;
/// `EXT_STATELESS_CAP`: the 36-byte stateless capability.
pub const EXT_STATELESS_CAP: u16 = 1 << 5;
/// `EXT_BULK_LAYOUT`: the optional bulk layout record.
pub const EXT_BULK_LAYOUT: u16 = 1 << 6;
/// `EXT_LEASE_FENCE`: the mandatory 12-byte client/generation fence.
pub const EXT_LEASE_FENCE: u16 = 1 << 7;
/// `EXT_SACK_NACK`: the advisory standalone BulkPage ACK/NACK record.
pub const EXT_SACK_NACK: u16 = 1 << 8;
/// `EXT_PAGE_MANIFEST`: the advisory page-integrity manifest record.
pub const EXT_PAGE_MANIFEST: u16 = 1 << 9;
/// `EXT_OPERATION_ID`: the advisory 16-byte operation ID record.
pub const EXT_OPERATION_ID: u16 = 1 << 11;
/// Every mandatory bit this dialect knows.
pub const EXT_KNOWN: u16 = 0x00FF;

/// The fixed record header length: `type[1] reserved[1] len[2]`.
pub const TLV_HEADER_LEN: usize = 4;
pub const LEN_DEADLINE: usize = 8;
pub const LEN_CAP_TOKEN: usize = 32;
pub const LEN_QID_VOLATILITY: usize = 10;
pub const LEN_STREAM_PRIO: usize = 4;
pub const LEN_OBINARY: usize = 0;
pub const LEN_STATELESS_CAP: usize = 36;
pub const LEN_LEASE_FENCE: usize = 12;
pub const RECORD_LEASE_FENCE: usize = record_len(LEN_LEASE_FENCE);
pub const LEN_SACK_NACK: usize = 24;
pub const RECORD_SACK_NACK: usize = record_len(LEN_SACK_NACK);
pub const LEN_OPERATION_ID: usize = 16;
pub const RECORD_OPERATION_ID: usize = record_len(LEN_OPERATION_ID);
pub const PAGE_MANIFEST_VERSION: u8 = 1;
pub const PAGE_MANIFEST_HEADER_LEN: usize = 32;
pub const PAGE_MANIFEST_ENTRY_LEN: usize = 36;
pub const PAGE_MANIFEST_MAX_ENTRIES: usize = 8;
pub const PAGE_BLAKE3_LEN: usize = 32;
pub const PAGE_MANIFEST_MAX_VALID_LEN: u32 = 4096;
pub const PAGE_MANIFEST_MAX_VALUE_LEN: usize =
    PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * PAGE_MANIFEST_MAX_ENTRIES;
pub const RECORD_PAGE_MANIFEST_MAX: usize = record_len(PAGE_MANIFEST_MAX_VALUE_LEN);
/// The maximum `EXT_PAGE_MANIFEST` value length (32-byte header plus 8 entries).
pub const LEN_PAGE_MANIFEST_MAX: usize = PAGE_MANIFEST_MAX_VALUE_LEN;
/// The worst-case padded `EXT_PAGE_MANIFEST` record length.
pub const RECORD_PAGE_MANIFEST_WORST: usize = RECORD_PAGE_MANIFEST_MAX;

/// The mandatory `EXT_LEASE_FENCE` 12-byte value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeaseFence {
    /// The authenticated pooled client id.
    pub client_id: u32,
    /// The lease generation the drained write belongs to.
    pub lease_generation: u64,
}

/// Why an `EXT_LEASE_FENCE` or `Tsync` generation was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseFenceError {
    /// No authenticated client context, or the asserted client differs.
    ClientMismatch,
    /// The generation is below the resource's current generation.
    Stale,
    /// The generation is above the resource's current generation.
    InvalidGeneration,
    /// The client does not own the lease at that generation.
    OwnerMismatch,
}

impl LeaseFenceError {
    /// The `Rerror` text for the refusal.
    pub const fn ename(self) -> &'static str {
        match self {
            LeaseFenceError::Stale => "stale lease generation",
            LeaseFenceError::InvalidGeneration => "invalid lease generation",
            LeaseFenceError::ClientMismatch | LeaseFenceError::OwnerMismatch => "permission denied",
        }
    }
}

impl LeaseFence {
    /// Encode the exact 12-byte little-endian value.
    pub fn to_bytes(self) -> [u8; LEN_LEASE_FENCE] {
        let mut out = [0u8; LEN_LEASE_FENCE];
        out[0..4].copy_from_slice(&self.client_id.to_le_bytes());
        out[4..12].copy_from_slice(&self.lease_generation.to_le_bytes());
        out
    }

    /// Decode an exact 12-byte little-endian value.
    pub fn from_bytes(bytes: &[u8; LEN_LEASE_FENCE]) -> LeaseFence {
        LeaseFence {
            client_id: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            lease_generation: u64::from_le_bytes(bytes[4..12].try_into().expect("8")),
        }
    }

    /// Validate the fence against the authenticated client, current lease
    /// generation and lease owner when known.
    pub fn validate(
        self,
        authenticated_client: Option<u32>,
        current_generation: Option<u64>,
        lease_owner: Option<u32>,
    ) -> Result<(), LeaseFenceError> {
        match authenticated_client {
            Some(client) if client == self.client_id => {}
            _ => return Err(LeaseFenceError::ClientMismatch),
        }
        if let Some(current) = current_generation {
            if self.lease_generation < current {
                return Err(LeaseFenceError::Stale);
            }
            if self.lease_generation > current {
                return Err(LeaseFenceError::InvalidGeneration);
            }
        }
        if let Some(owner) = lease_owner
            && owner != self.client_id
        {
            return Err(LeaseFenceError::OwnerMismatch);
        }
        Ok(())
    }
}

/// The `EXT_SACK_NACK` 24-byte value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SackNack {
    pub cum_ack_seq: u64,
    pub sack_bitmap: u64,
    pub nack_seq: u64,
}

/// One `EXT_PAGE_MANIFEST` page digest entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageManifestEntry {
    pub valid_len: u32,
    pub page_blake3: [u8; PAGE_BLAKE3_LEN],
}

impl PageManifestEntry {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=PAGE_MANIFEST_MAX_VALID_LEN).contains(&self.valid_len) {
            return Err("tlv: bad page manifest valid_len");
        }
        Ok(())
    }
}

/// The decoded `EXT_PAGE_MANIFEST` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageManifest {
    pub authority_id: u32,
    pub qid_path: u64,
    pub qid_vers: u32,
    pub first_page_index: u64,
    pub page_count: u16,
    pub entries: [PageManifestEntry; PAGE_MANIFEST_MAX_ENTRIES],
}

impl PageManifest {
    pub fn new(
        authority_id: u32,
        qid_path: u64,
        qid_vers: u32,
        first_page_index: u64,
        entries: &[PageManifestEntry],
    ) -> Result<PageManifest, &'static str> {
        PageManifest::from_entries(authority_id, qid_path, qid_vers, first_page_index, entries)
    }

    pub fn from_entries(
        authority_id: u32,
        qid_path: u64,
        qid_vers: u32,
        first_page_index: u64,
        entries: &[PageManifestEntry],
    ) -> Result<PageManifest, &'static str> {
        if entries.is_empty() || entries.len() > PAGE_MANIFEST_MAX_ENTRIES {
            return Err("tlv: bad page manifest page_count");
        }
        let mut slots = [PageManifestEntry::default(); PAGE_MANIFEST_MAX_ENTRIES];
        for (slot, entry) in slots.iter_mut().zip(entries) {
            entry.validate()?;
            *slot = *entry;
        }
        Ok(PageManifest {
            authority_id,
            qid_path,
            qid_vers,
            first_page_index,
            page_count: entries.len() as u16,
            entries: slots,
        })
    }

    pub fn entries(&self) -> &[PageManifestEntry] {
        let n = (self.page_count as usize).min(PAGE_MANIFEST_MAX_ENTRIES);
        &self.entries[..n]
    }

    pub fn value_len(&self) -> usize {
        PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * self.page_count as usize
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let n = self.page_count as usize;
        if self.page_count == 0 || n > PAGE_MANIFEST_MAX_ENTRIES {
            return Err("tlv: bad page manifest page_count");
        }
        for entry in &self.entries[..n] {
            entry.validate()?;
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let n = self.page_count as usize;
        let mut out =
            Vec::with_capacity(PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * n);
        out.push(PAGE_MANIFEST_VERSION);
        out.push(0);
        out.extend_from_slice(&self.authority_id.to_le_bytes());
        out.extend_from_slice(&self.qid_path.to_le_bytes());
        out.extend_from_slice(&self.qid_vers.to_le_bytes());
        out.extend_from_slice(&self.first_page_index.to_le_bytes());
        out.extend_from_slice(&self.page_count.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(PAGE_MANIFEST_HEADER_LEN as u16).to_le_bytes());
        for entry in &self.entries[..n] {
            out.extend_from_slice(&entry.valid_len.to_le_bytes());
            out.extend_from_slice(&entry.page_blake3);
        }
        Ok(out)
    }

    pub fn encode_value(&self) -> Result<Vec<u8>, &'static str> {
        self.to_bytes()
    }

    pub fn from_bytes(value: &[u8]) -> Result<PageManifest, &'static str> {
        if value.len() < PAGE_MANIFEST_HEADER_LEN {
            return Err("tlv: wrong value length");
        }
        let extra = value.len() - PAGE_MANIFEST_HEADER_LEN;
        if extra % PAGE_MANIFEST_ENTRY_LEN != 0 {
            return Err("tlv: wrong value length");
        }
        let n = extra / PAGE_MANIFEST_ENTRY_LEN;
        if n == 0 || n > PAGE_MANIFEST_MAX_ENTRIES {
            return Err("tlv: wrong value length");
        }
        if value[0] != PAGE_MANIFEST_VERSION {
            return Err("tlv: bad page manifest version");
        }
        if value[1] != 0 {
            return Err("tlv: bad page manifest flags");
        }
        let authority_id = u32::from_le_bytes(value[2..6].try_into().expect("4"));
        let qid_path = u64::from_le_bytes(value[6..14].try_into().expect("8"));
        let qid_vers = u32::from_le_bytes(value[14..18].try_into().expect("4"));
        let first_page_index = u64::from_le_bytes(value[18..26].try_into().expect("8"));
        let page_count = u16::from_le_bytes(value[26..28].try_into().expect("2"));
        let reserved = u16::from_le_bytes(value[28..30].try_into().expect("2"));
        let header_len = u16::from_le_bytes(value[30..32].try_into().expect("2"));
        if page_count as usize != n {
            return Err("tlv: bad page manifest page_count");
        }
        if reserved != 0 {
            return Err("tlv: bad page manifest reserved");
        }
        if header_len as usize != PAGE_MANIFEST_HEADER_LEN {
            return Err("tlv: bad page manifest header_len");
        }
        let mut manifest = PageManifest {
            authority_id,
            qid_path,
            qid_vers,
            first_page_index,
            page_count,
            entries: [PageManifestEntry::default(); PAGE_MANIFEST_MAX_ENTRIES],
        };
        for (i, slot) in manifest.entries[..n].iter_mut().enumerate() {
            let at = PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * i;
            let valid_len = u32::from_le_bytes(value[at..at + 4].try_into().expect("4"));
            let mut page_blake3 = [0u8; PAGE_BLAKE3_LEN];
            page_blake3.copy_from_slice(&value[at + 4..at + PAGE_MANIFEST_ENTRY_LEN]);
            *slot = PageManifestEntry { valid_len, page_blake3 };
            slot.validate()?;
        }
        Ok(manifest)
    }
}

impl SackNack {
    pub fn to_bytes(self) -> [u8; LEN_SACK_NACK] {
        let mut out = [0u8; LEN_SACK_NACK];
        out[0..8].copy_from_slice(&self.cum_ack_seq.to_le_bytes());
        out[8..16].copy_from_slice(&self.sack_bitmap.to_le_bytes());
        out[16..24].copy_from_slice(&self.nack_seq.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; LEN_SACK_NACK]) -> SackNack {
        SackNack {
            cum_ack_seq: u64::from_le_bytes(bytes[0..8].try_into().expect("8")),
            sack_bitmap: u64::from_le_bytes(bytes[8..16].try_into().expect("8")),
            nack_seq: u64::from_le_bytes(bytes[16..24].try_into().expect("8")),
        }
    }
}

/// The `EXT_QID_VOLATILITY` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QidVolatility {
    pub class: u8,
    pub lease_gen: u64,
    pub granted_mode: u8,
}

impl QidVolatility {
    pub fn new(class: VolatilityClass, lease_gen: u64, granted_mode: u8) -> QidVolatility {
        QidVolatility { class: class.as_byte(), lease_gen, granted_mode }
    }

    pub fn class(&self) -> Option<VolatilityClass> {
        VolatilityClass::from_byte(self.class)
    }
}

/// The extension values a packet carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exts {
    pub deadline: Option<u64>,
    pub cap_token: Option<[u8; LEN_CAP_TOKEN]>,
    pub qid_volatility: Option<QidVolatility>,
    pub stream_prio: Option<u32>,
    pub obinary: bool,
    pub stateless_cap: Option<[u8; LEN_STATELESS_CAP]>,
    pub bulk_layout: Option<Vec<u8>>,
    pub lease_fence: Option<LeaseFence>,
    pub sack_nack: Option<SackNack>,
    pub page_manifest: Option<PageManifest>,
    pub operation_id: Option<[u8; LEN_OPERATION_ID]>,
    pub skipped_advisory_mask: u16,
}

impl Exts {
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
        if self.operation_id.is_some() {
            mask |= EXT_OPERATION_ID;
        }
        mask
    }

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
        if let Some(layout) = &self.bulk_layout {
            len += record_len(layout.len());
        }
        if self.lease_fence.is_some() {
            len += RECORD_LEASE_FENCE;
        }
        if self.sack_nack.is_some() {
            len += RECORD_SACK_NACK;
        }
        if let Some(manifest) = &self.page_manifest {
            let value_len =
                PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * manifest.page_count as usize;
            len += record_len(value_len);
        }
        if self.operation_id.is_some() {
            len += RECORD_OPERATION_ID;
        }
        len
    }
}

pub const fn record_len(value_len: usize) -> usize {
    (TLV_HEADER_LEN + value_len).next_multiple_of(8)
}

fn fixed_value_len(bit: u16) -> Option<usize> {
    match bit {
        EXT_DEADLINE => Some(LEN_DEADLINE),
        EXT_CAP_TOKEN => Some(LEN_CAP_TOKEN),
        EXT_QID_VOLATILITY => Some(LEN_QID_VOLATILITY),
        EXT_STREAM_PRIO => Some(LEN_STREAM_PRIO),
        EXT_OBINARY => Some(LEN_OBINARY),
        EXT_STATELESS_CAP => Some(LEN_STATELESS_CAP),
        EXT_LEASE_FENCE => Some(LEN_LEASE_FENCE),
        EXT_SACK_NACK => Some(LEN_SACK_NACK),
        EXT_OPERATION_ID => Some(LEN_OPERATION_ID),
        _ => None,
    }
}

/// Parse the ExtTLVs area named by `mask`.
pub fn parse(mask: u16, area: &[u8]) -> Result<Exts, &'static str> {
    if mask & EXT_MANDATORY_MASK & !EXT_KNOWN != 0 {
        return Err("tlv: unknown mandatory extension bit");
    }
    if area.len() % 8 != 0 {
        return Err("tlv: area length is not a multiple of 8");
    }
    let mut exts = Exts::default();
    let mut pos = 0usize;
    let mut seen_mask = 0u16;
    let mut prev_type: Option<u8> = None;
    while pos < area.len() {
        let Some(header) = area.get(pos..pos + TLV_HEADER_LEN) else {
            return Err("tlv: trailing bytes");
        };
        let rec_type = header[0];
        let reserved = header[1];
        let len = u16::from_le_bytes([header[2], header[3]]) as usize;
        if reserved != 0 {
            return Err("tlv: nonzero reserved byte");
        }
        if rec_type >= 16 {
            return Err("tlv: record type outside 0..=15");
        }
        if let Some(prev) = prev_type {
            if rec_type == prev {
                return Err("tlv: duplicate record type");
            }
            if rec_type < prev {
                return Err("tlv: record type out of order");
            }
        }
        let rec_bit = 1u16 << rec_type;
        if rec_bit & mask == 0 {
            return Err("tlv: record type not in mask");
        }
        if fixed_value_len(rec_bit).is_some_and(|expected| len != expected) {
            return Err("tlv: wrong value length");
        }
        let padded = record_len(len);
        let Some(rec_end) = pos.checked_add(padded) else {
            return Err("tlv: record length overflow");
        };
        let Some(record) = area.get(pos..rec_end) else {
            return Err("tlv: record value truncated");
        };
        if record[TLV_HEADER_LEN + len..].iter().any(|&b| b != 0) {
            return Err("tlv: nonzero padding byte");
        }
        let value = &record[TLV_HEADER_LEN..TLV_HEADER_LEN + len];
        match rec_bit {
            EXT_DEADLINE => {
                let bytes: [u8; LEN_DEADLINE] = value.try_into().map_err(|_| "tlv: wrong value length")?;
                let budget = u64::from_le_bytes(bytes);
                if budget == 0 {
                    return Err("tlv: deadline is already expired");
                }
                exts.deadline = Some(budget);
            }
            EXT_CAP_TOKEN => {
                let bytes: [u8; LEN_CAP_TOKEN] = value.try_into().map_err(|_| "tlv: wrong value length")?;
                exts.cap_token = Some(bytes);
            }
            EXT_QID_VOLATILITY => {
                let class = value[0];
                if VolatilityClass::from_byte(class).is_none() {
                    return Err("tlv: invalid volatility class");
                }
                exts.qid_volatility = Some(QidVolatility {
                    class,
                    lease_gen: u64::from_le_bytes(value[1..9].try_into().expect("8")),
                    granted_mode: value[9],
                });
            }
            EXT_STREAM_PRIO => {
                let bytes: [u8; LEN_STREAM_PRIO] = value.try_into().map_err(|_| "tlv: wrong value length")?;
                exts.stream_prio = Some(u32::from_le_bytes(bytes));
            }
            EXT_OBINARY => exts.obinary = true,
            EXT_STATELESS_CAP => {
                let bytes: [u8; LEN_STATELESS_CAP] =
                    value.try_into().map_err(|_| "tlv: wrong value length")?;
                exts.stateless_cap = Some(bytes);
            }
            EXT_BULK_LAYOUT => {
                if value.len() < 10 || value.len() > 24 || (value.len() - 8) % 2 != 0 || value[0] != 1 {
                    return Err("tlv: bad bulk layout");
                }
                let chunks = u16::from_le_bytes([value[2], value[3]]) as usize;
                if chunks == 0 || chunks > 8 || 8 + 2 * chunks != value.len() {
                    return Err("tlv: bad bulk layout");
                }
                exts.bulk_layout = Some(value.to_vec());
            }
            EXT_LEASE_FENCE => {
                let bytes: [u8; LEN_LEASE_FENCE] =
                    value.try_into().map_err(|_| "tlv: wrong value length")?;
                exts.lease_fence = Some(LeaseFence::from_bytes(&bytes));
            }
            EXT_SACK_NACK => {
                let bytes: [u8; LEN_SACK_NACK] =
                    value.try_into().map_err(|_| "tlv: wrong value length")?;
                exts.sack_nack = Some(SackNack::from_bytes(&bytes));
            }
            EXT_PAGE_MANIFEST => {
                exts.page_manifest = Some(PageManifest::from_bytes(value)?);
            }
            EXT_OPERATION_ID => {
                let bytes: [u8; LEN_OPERATION_ID] =
                    value.try_into().map_err(|_| "tlv: wrong value length")?;
                if bytes.iter().all(|&b| b == 0) {
                    return Err("operation id required");
                }
                exts.operation_id = Some(bytes);
            }
            _ if rec_bit & EXT_ADVISORY_MASK != 0 => {
                exts.skipped_advisory_mask |= rec_bit;
            }
            _ => return Err("tlv: unknown mandatory extension bit"),
        }
        seen_mask |= rec_bit;
        prev_type = Some(rec_type);
        pos = rec_end;
    }
    if seen_mask != mask {
        if mask & !seen_mask != 0 {
            return Err("tlv: set bit has no record");
        }
        return Err("tlv: trailing bytes");
    }
    Ok(exts)
}

/// Subtract local residence nanoseconds from a relative `EXT_DEADLINE` record.
pub fn deduct_deadline(area: &mut [u8], mask: u16, elapsed_ns: u64) -> Result<u64, &'static str> {
    if mask & EXT_DEADLINE == 0 {
        return Ok(u64::MAX);
    }
    let mut pos = 0usize;
    while pos + TLV_HEADER_LEN <= area.len() {
        let rec_type = area[pos];
        let len = u16::from_le_bytes([area[pos + 2], area[pos + 3]]) as usize;
        let rec_len = record_len(len);
        if pos + rec_len > area.len() {
            return Err("tlv: truncated record");
        }
        if rec_type == EXT_DEADLINE.trailing_zeros() as u8 {
            if len != LEN_DEADLINE {
                return Err("tlv: wrong deadline length");
            }
            let mut bytes = [0u8; LEN_DEADLINE];
            bytes.copy_from_slice(&area[pos + TLV_HEADER_LEN..pos + TLV_HEADER_LEN + len]);
            let remaining = u64::from_le_bytes(bytes).saturating_sub(elapsed_ns);
            if remaining == 0 {
                return Err("tlv: deadline expired at this hop");
            }
            area[pos + TLV_HEADER_LEN..pos + TLV_HEADER_LEN + len].copy_from_slice(&remaining.to_le_bytes());
            return Ok(remaining);
        }
        pos += rec_len;
    }
    Err("tlv: deadline bit set but no record")
}

/// Append the encoded records for `exts` to `out`, in ascending type order.
pub fn encode(exts: &Exts, out: &mut Vec<u8>) {
    if let Some(value) = exts.deadline {
        push_record(out, EXT_DEADLINE.trailing_zeros() as u8, &value.to_le_bytes());
    }
    if let Some(value) = exts.cap_token {
        push_record(out, EXT_CAP_TOKEN.trailing_zeros() as u8, &value);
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
        push_record(out, EXT_STATELESS_CAP.trailing_zeros() as u8, &value);
    }
    if let Some(value) = &exts.bulk_layout {
        push_record(out, EXT_BULK_LAYOUT.trailing_zeros() as u8, value);
    }
    if let Some(value) = exts.lease_fence {
        push_record(out, EXT_LEASE_FENCE.trailing_zeros() as u8, &value.to_bytes());
    }
    if let Some(value) = exts.sack_nack {
        push_record(out, EXT_SACK_NACK.trailing_zeros() as u8, &value.to_bytes());
    }
    if let Some(value) = &exts.page_manifest {
        let bytes = value.to_bytes().expect("page manifest validates");
        push_record(out, EXT_PAGE_MANIFEST.trailing_zeros() as u8, &bytes);
    }
    if let Some(value) = exts.operation_id {
        push_record(out, EXT_OPERATION_ID.trailing_zeros() as u8, &value);
    }
}

fn push_record(out: &mut Vec<u8>, type_index: u8, value: &[u8]) {
    let start = out.len();
    out.push(type_index);
    out.push(0);
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value);
    out.resize(start + record_len(value.len()), 0);
}

pub fn stream_prio_parts(value: u32) -> (u8, u32) {
    ((value >> 30) as u8, value & 0x3fff_ffff)
}

/// The worst-case extension area reserved for one reply.
pub const EXT_HEADER_RESERVE: usize = EXT_HEADER_LEN + RECORD_PAGE_MANIFEST_MAX;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aead_userland_unknown_advisory_records_skip_cleanly() {
        let mut area = Vec::new();
        area.extend_from_slice(&[0, 0, 8, 0]);
        area.extend_from_slice(&5_000_000u64.to_le_bytes());
        area.extend_from_slice(&[0, 0, 0, 0]);
        // An unknown advisory record, bit 10: type 10, reserved 0, len 4.
        area.extend_from_slice(&[10, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let exts = parse(EXT_DEADLINE | (1 << 10), &area)
            .expect("an unknown advisory record is skipped, not refused");
        assert_eq!(exts.deadline, Some(5_000_000));
        assert_eq!(exts.skipped_advisory_mask, 1 << 10);

        let mut reserved = area.clone();
        reserved[17] = 1;
        assert_eq!(parse(EXT_DEADLINE | (1 << 10), &reserved), Err("tlv: nonzero reserved byte"));

        let mut padding = area[..16].to_vec();
        padding.extend_from_slice(&[10, 0, 1, 0, 0xA5, 1, 0, 0]);
        assert_eq!(parse(EXT_DEADLINE | (1 << 10), &padding), Err("tlv: nonzero padding byte"));

        let mut truncated = area.clone();
        truncated[18] = 7;
        assert_eq!(
            parse(EXT_DEADLINE | (1 << 10), &truncated),
            Err("tlv: record value truncated")
        );
        assert_eq!(parse(EXT_DEADLINE | (1 << 10), &area[..area.len() - 1]), Err("tlv: area length is not a multiple of 8"));
        assert_eq!(parse(EXT_DEADLINE, &area), Err("tlv: record type not in mask"));
        assert_eq!(parse(EXT_DEADLINE | (1 << 10), &area[..16]), Err("tlv: set bit has no record"));
        assert_eq!(parse(EXT_DEADLINE | 0x0080, &[]), Err("tlv: set bit has no record"));

        let mut out_of_order = area[..16].to_vec();
        out_of_order.extend_from_slice(&[12, 0, 0, 0, 0, 0, 0, 0]);
        out_of_order.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            parse(EXT_DEADLINE | (1 << 10) | (1 << 12), &out_of_order),
            Err("tlv: record type out of order")
        );
    }

    fn sack_nack() -> SackNack {
        SackNack {
            cum_ack_seq: 0x0102_0304_0506_0708,
            sack_bitmap: 0x1112_1314_1516_1718,
            nack_seq: u64::MAX,
        }
    }

    const SACK_NACK_RECORD_HEX: &str =
        "0800180008070605040302011817161514131211ffffffffffffffff00000000";

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sack_nack_round_trips_as_a_32_byte_record() {
        let value = sack_nack();
        let raw = value.to_bytes();
        assert_eq!(raw.len(), LEN_SACK_NACK);
        assert_eq!(LEN_SACK_NACK, 24);
        assert_eq!(RECORD_SACK_NACK, 32);
        assert_eq!(record_len(LEN_SACK_NACK), 32);
        assert_eq!(SackNack::from_bytes(&raw), value);

        let exts = Exts { sack_nack: Some(value), ..Exts::default() };
        assert_eq!(exts.mask(), EXT_SACK_NACK);
        assert_eq!(exts.encoded_len(), RECORD_SACK_NACK);
        let mut area = Vec::new();
        encode(&exts, &mut area);
        assert_eq!(area.len(), exts.encoded_len());
        assert_eq!(hex(&area), SACK_NACK_RECORD_HEX);
        let back = parse(exts.mask(), &area).unwrap();
        assert_eq!(back, exts);
        assert_eq!(back.sack_nack, Some(value));

        let both = Exts {
            deadline: Some(5_000_000),
            sack_nack: Some(value),
            ..Exts::default()
        };
        assert_eq!(both.encoded_len(), record_len(LEN_DEADLINE) + RECORD_SACK_NACK);
        let mut area = Vec::new();
        encode(&both, &mut area);
        assert_eq!(area.len(), both.encoded_len());
        assert_eq!(parse(both.mask(), &area).unwrap(), both);
    }

    #[test]
    fn sack_nack_rejects_wrong_lengths_truncation_and_nonzero_padding() {
        let area = {
            let mut area = Vec::new();
            encode(&Exts { sack_nack: Some(sack_nack()), ..Exts::default() }, &mut area);
            area
        };
        for wrong_len in [0u16, 23, 25, 32] {
            let mut bad = area.clone();
            bad[2..4].copy_from_slice(&wrong_len.to_le_bytes());
            if wrong_len != 24 {
                assert_eq!(
                    parse(EXT_SACK_NACK, &bad),
                    Err("tlv: wrong value length"),
                    "len {wrong_len}"
                );
            }
        }

        assert_eq!(parse(EXT_SACK_NACK, &area[..24]), Err("tlv: record value truncated"));
        assert_eq!(
            parse(EXT_SACK_NACK, &area[..area.len() - 1]),
            Err("tlv: area length is not a multiple of 8")
        );
        let mut padding = area.clone();
        padding[31] = 1;
        assert_eq!(parse(EXT_SACK_NACK, &padding), Err("tlv: nonzero padding byte"));
        let mut reserved = area.clone();
        reserved[1] = 1;
        assert_eq!(parse(EXT_SACK_NACK, &reserved), Err("tlv: nonzero reserved byte"));
        assert_eq!(
            parse(EXT_SACK_NACK, &area[..16]),
            Err("tlv: record value truncated")
        );
        assert_eq!(parse(EXT_SACK_NACK, &[]), Err("tlv: set bit has no record"));
        assert_eq!(parse(EXT_DEADLINE, &area), Err("tlv: record type not in mask"));
        assert_eq!(
            parse(EXT_DEADLINE | EXT_SACK_NACK, &area),
            Err("tlv: set bit has no record")
        );
    }

    #[test]
    fn sack_nack_is_typed_while_later_advisory_bits_still_skip() {
        let mut area = Vec::new();
        encode(&Exts { sack_nack: Some(sack_nack()), ..Exts::default() }, &mut area);
        area.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0]);
        area.extend_from_slice(&[12, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let mask = EXT_SACK_NACK | (1 << 10) | (1 << 12);
        let exts = parse(mask, &area).unwrap();
        assert_eq!(exts.sack_nack, Some(sack_nack()));
        assert_eq!(exts.skipped_advisory_mask, (1 << 10) | (1 << 12));
        assert_eq!(exts.mask(), EXT_SACK_NACK);
        assert_eq!(exts.encoded_len(), RECORD_SACK_NACK);
    }

    const VALID_LENS: [u32; 8] = [4096, 1, 17, 2048, 4095, 2, 777, 4096];

    fn manifest_digest(i: usize) -> [u8; 32] {
        std::array::from_fn(|j| (i as u8).wrapping_mul(31).wrapping_add(j as u8))
    }

    fn manifest_entries(n: usize) -> Vec<PageManifestEntry> {
        (0..n)
            .map(|i| PageManifestEntry {
                valid_len: VALID_LENS[i],
                page_blake3: manifest_digest(i),
            })
            .collect()
    }

    fn raw_manifest(
        authority_id: u32,
        qid_path: u64,
        qid_vers: u32,
        first_page_index: u64,
        entries: &[PageManifestEntry],
    ) -> Vec<u8> {
        let mut value = Vec::with_capacity(PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * entries.len());
        value.push(1);
        value.push(0);
        value.extend_from_slice(&authority_id.to_le_bytes());
        value.extend_from_slice(&qid_path.to_le_bytes());
        value.extend_from_slice(&qid_vers.to_le_bytes());
        value.extend_from_slice(&first_page_index.to_le_bytes());
        value.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        value.extend_from_slice(&0u16.to_le_bytes());
        value.extend_from_slice(&32u16.to_le_bytes());
        for entry in entries {
            value.extend_from_slice(&entry.valid_len.to_le_bytes());
            value.extend_from_slice(&entry.page_blake3);
        }
        value
    }

    fn raw_record(type_index: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![type_index, 0, (value.len() & 0xff) as u8, (value.len() >> 8) as u8];
        out.extend_from_slice(value);
        out.resize((TLV_HEADER_LEN + value.len()).next_multiple_of(8), 0);
        out
    }

    fn manifest_fixture(n: usize) -> (PageManifest, Vec<u8>) {
        let entries = manifest_entries(n);
        let authority_id = 0x1122_3344;
        let qid_path = 0x0102_0304_0506_0708;
        let qid_vers = 0x5566_7788;
        let first_page_index = 0x1020_3040_5060_7080;
        let manifest =
            PageManifest::new(authority_id, qid_path, qid_vers, first_page_index, &entries).unwrap();
        let value = raw_manifest(authority_id, qid_path, qid_vers, first_page_index, &entries);
        (manifest, raw_record(EXT_PAGE_MANIFEST.trailing_zeros() as u8, &value))
    }

    #[test]
    fn page_manifest_round_trips_for_one_and_eight_entries() {
        for n in [1usize, 8] {
            let (manifest, record) = manifest_fixture(n);
            assert_eq!(manifest.page_count, n as u16);
            assert_eq!(manifest.authority_id, 0x1122_3344);
            assert_eq!(manifest.qid_path, 0x0102_0304_0506_0708);
            assert_eq!(manifest.qid_vers, 0x5566_7788);
            assert_eq!(manifest.first_page_index, 0x1020_3040_5060_7080);
            for (i, entry) in manifest.entries[..n].iter().enumerate() {
                assert_eq!(entry.valid_len, VALID_LENS[i]);
                assert_eq!(entry.page_blake3, manifest_digest(i));
            }
            assert_eq!(manifest.to_bytes().unwrap(), raw_manifest(0x1122_3344, 0x0102_0304_0506_0708, 0x5566_7788, 0x1020_3040_5060_7080, &manifest_entries(n)));

            let value_len = PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * n;
            let expected_len = (TLV_HEADER_LEN + value_len).next_multiple_of(8);
            assert_eq!(record.len(), expected_len);
            let exts = Exts { page_manifest: Some(manifest), ..Exts::default() };
            assert_eq!(exts.mask(), EXT_PAGE_MANIFEST);
            assert_eq!(exts.encoded_len(), expected_len);
            let mut area = Vec::new();
            encode(&exts, &mut area);
            assert_eq!(area, record);
            let back = parse(EXT_PAGE_MANIFEST, &area).unwrap();
            assert_eq!(back, exts);
            assert_eq!(back.page_manifest.unwrap(), manifest);
        }
        assert_eq!(manifest_fixture(1).1.len(), 72);
        assert_eq!(manifest_fixture(8).1.len(), 328);
        assert_eq!(RECORD_PAGE_MANIFEST_MAX, 328);

        let deadline_record = {
            let mut area = Vec::new();
            encode(&Exts { deadline: Some(5_000_000), ..Exts::default() }, &mut area);
            area
        };
        let (manifest, manifest_record) = manifest_fixture(8);
        let mut area = Vec::new();
        encode(
            &Exts {
                deadline: Some(5_000_000),
                page_manifest: Some(manifest),
                ..Exts::default()
            },
            &mut area,
        );
        assert_eq!(&area[..deadline_record.len()], &deadline_record[..]);
        assert_eq!(&area[deadline_record.len()..], &manifest_record[..]);
        assert_eq!(area.len(), record_len(LEN_DEADLINE) + RECORD_PAGE_MANIFEST_MAX);
    }

    #[test]
    fn page_manifest_rejects_bad_header_length_and_entry_lengths() {
        let entries = manifest_entries(1);
        let value = raw_manifest(0x1122_3344, 7, 9, 11, &entries);
        for len in [0usize, 31, 32, 67, 69] {
            let mut bad = value.clone();
            if len > bad.len() {
                bad.resize(len, 0);
            } else {
                bad.truncate(len);
            }
            assert_eq!(
                parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad)),
                Err("tlv: wrong value length"),
                "value len {len}"
            );
        }
        let mut two = entries.clone();
        two.push(entries[0]);
        let mut bad_two = raw_manifest(0x1122_3344, 7, 9, 11, &two);
        bad_two[26..28].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad_two)),
            Err("tlv: bad page manifest page_count")
        );

        let mut nine = manifest_entries(8);
        nine.push(entries[0]);
        let bad_nine = raw_manifest(0x1122_3344, 7, 9, 11, &nine);
        assert_eq!(bad_nine.len(), PAGE_MANIFEST_HEADER_LEN + PAGE_MANIFEST_ENTRY_LEN * 9);
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad_nine)),
            Err("tlv: wrong value length")
        );

        let cases: [(usize, u8, &str); 8] = [
            (0, 0, "tlv: bad page manifest version"),
            (0, 2, "tlv: bad page manifest version"),
            (1, 1, "tlv: bad page manifest flags"),
            (26, 2, "tlv: bad page manifest page_count"),
            (27, 1, "tlv: bad page manifest page_count"),
            (28, 1, "tlv: bad page manifest reserved"),
            (30, 31, "tlv: bad page manifest header_len"),
            (31, 1, "tlv: bad page manifest header_len"),
        ];
        for (offset, byte, expected) in cases {
            let mut bad = value.clone();
            bad[offset] = byte;
            assert_eq!(
                parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad)),
                Err(expected),
                "offset {offset} = {byte}"
            );
        }
        let mut bad_count = value.clone();
        bad_count[26..28].copy_from_slice(&9u16.to_le_bytes());
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad_count)),
            Err("tlv: bad page manifest page_count")
        );
        for valid_len in [0u32, 4097, u32::MAX] {
            let mut bad = value.clone();
            bad[32..36].copy_from_slice(&valid_len.to_le_bytes());
            assert_eq!(
                parse(EXT_PAGE_MANIFEST, &raw_record(9, &bad)),
                Err("tlv: bad page manifest valid_len"),
                "valid_len {valid_len}"
            );
        }
        for good_len in [1u32, 4096] {
            let mut good = value.clone();
            good[32..36].copy_from_slice(&good_len.to_le_bytes());
            assert!(parse(EXT_PAGE_MANIFEST, &raw_record(9, &good)).is_ok());
        }
    }

    #[test]
    fn page_manifest_rejects_truncation_padding_and_order() {
        let (manifest, record) = manifest_fixture(8);
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &record[..320]),
            Err("tlv: record value truncated")
        );
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &record[..record.len() - 1]),
            Err("tlv: area length is not a multiple of 8")
        );
        let mut padding = record.clone();
        *padding.last_mut().unwrap() = 1;
        assert_eq!(parse(EXT_PAGE_MANIFEST, &padding), Err("tlv: nonzero padding byte"));
        let mut reserved = record.clone();
        reserved[1] = 1;
        assert_eq!(parse(EXT_PAGE_MANIFEST, &reserved), Err("tlv: nonzero reserved byte"));
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &record[..8]),
            Err("tlv: record value truncated")
        );
        assert_eq!(parse(EXT_PAGE_MANIFEST, &[]), Err("tlv: set bit has no record"));
        assert_eq!(
            parse(EXT_SACK_NACK, &record),
            Err("tlv: record type not in mask")
        );

        let mut duplicate = record.clone();
        duplicate.extend_from_slice(&record);
        assert_eq!(
            parse(EXT_PAGE_MANIFEST, &duplicate),
            Err("tlv: duplicate record type")
        );

        let mut out_of_order = record.clone();
        out_of_order.extend_from_slice(&{
            let mut area = Vec::new();
            encode(&Exts { deadline: Some(5_000_000), ..Exts::default() }, &mut area);
            area
        });
        assert_eq!(
            parse(EXT_PAGE_MANIFEST | EXT_DEADLINE, &out_of_order),
            Err("tlv: record type out of order")
        );

        let mut with_unknown = record.clone();
        with_unknown.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0]);
        with_unknown.extend_from_slice(&[12, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let mask = EXT_PAGE_MANIFEST | (1 << 10) | (1 << 12);
        let exts = parse(mask, &with_unknown).unwrap();
        assert_eq!(exts.page_manifest, Some(manifest));
        assert_eq!(exts.skipped_advisory_mask, (1 << 10) | (1 << 12));
        assert_eq!(exts.mask(), EXT_PAGE_MANIFEST);
        assert_eq!(exts.encoded_len(), 328);
    }

    #[test]
    fn page_manifest_encode_validates_and_worst_case_is_328_bytes() {
        assert_eq!(PAGE_MANIFEST_MAX_VALUE_LEN, 320);
        assert_eq!(RECORD_PAGE_MANIFEST_MAX, 328);
        assert_eq!(record_len(PAGE_MANIFEST_MAX_VALUE_LEN), 328);
        assert!(EXT_HEADER_RESERVE >= EXT_HEADER_LEN + RECORD_PAGE_MANIFEST_MAX);

        let entries = manifest_entries(1);
        assert!(PageManifest::new(1, 2, 3, 4, &[]).is_err());
        let mut nine = manifest_entries(8);
        nine.push(entries[0]);
        assert!(PageManifest::new(1, 2, 3, 4, &nine).is_err());
        let mut invalid_entry = entries.clone();
        invalid_entry[0].valid_len = 0;
        assert!(PageManifest::new(1, 2, 3, 4, &invalid_entry).is_err());
        invalid_entry[0].valid_len = 4097;
        assert!(PageManifest::new(1, 2, 3, 4, &invalid_entry).is_err());

        let mut manifest = PageManifest::new(1, 2, 3, 4, &entries).unwrap();
        manifest.page_count = 0;
        assert!(manifest.to_bytes().is_err());
        manifest.page_count = 9;
        assert!(manifest.to_bytes().is_err());
        manifest.page_count = 1;
        manifest.entries[0].valid_len = 0;
        assert!(manifest.to_bytes().is_err());
        manifest.entries[0].valid_len = 4097;
        assert!(manifest.to_bytes().is_err());

        let (full, record) = manifest_fixture(8);
        assert_eq!(record.len(), 328);
        let exts = Exts { page_manifest: Some(full), ..Exts::default() };
        assert_eq!(exts.encoded_len(), 328);
    }
}

#[cfg(test)]
mod p5a_lease_fence_tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn fence() -> LeaseFence {
        LeaseFence { client_id: 0x1122_3344, lease_generation: 0x0102_0304_0506_0708 }
    }

    fn fence_area() -> Vec<u8> {
        let mut area = Vec::new();
        encode(&Exts { lease_fence: Some(fence()), ..Exts::default() }, &mut area);
        area
    }

    #[test]
    fn lease_fence_round_trips_as_a_16_byte_record() {
        assert_eq!(EXT_LEASE_FENCE, 1 << 7);
        assert_eq!(EXT_KNOWN & EXT_LEASE_FENCE, EXT_LEASE_FENCE);
        assert_eq!(LEN_LEASE_FENCE, 12);
        assert_eq!(RECORD_LEASE_FENCE, 16);
        assert_eq!(record_len(LEN_LEASE_FENCE), 16);

        let value = fence();
        let raw = value.to_bytes();
        assert_eq!(raw.len(), 12);
        assert_eq!(&raw[0..4], &0x1122_3344u32.to_le_bytes());
        assert_eq!(&raw[4..12], &0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(LeaseFence::from_bytes(&raw), value);

        let exts = Exts { lease_fence: Some(value), ..Exts::default() };
        assert_eq!(exts.mask(), EXT_LEASE_FENCE);
        assert_eq!(exts.encoded_len(), RECORD_LEASE_FENCE);
        let mut area = Vec::new();
        encode(&exts, &mut area);
        assert_eq!(area.len(), exts.encoded_len());
        assert_eq!(hex(&area), "07000c00443322110807060504030201");
        let back = parse(exts.mask(), &area).unwrap();
        assert_eq!(back, exts);
        assert_eq!(back.lease_fence, Some(value));
    }

    #[test]
    fn lease_fence_orders_before_sack_nack_and_keeps_unknown_advisory_skipping() {
        let exts = Exts {
            deadline: Some(5_000_000),
            lease_fence: Some(fence()),
            sack_nack: Some(SackNack { cum_ack_seq: 1, sack_bitmap: 2, nack_seq: 3 }),
            ..Exts::default()
        };
        assert_eq!(
            exts.encoded_len(),
            record_len(LEN_DEADLINE) + RECORD_LEASE_FENCE + RECORD_SACK_NACK
        );
        let mut area = Vec::new();
        encode(&exts, &mut area);
        assert_eq!(area.len(), exts.encoded_len());
        assert_eq!(area[0], 0);
        assert_eq!(area[16], 7);
        assert_eq!(area[32], 8);
        assert_eq!(parse(exts.mask(), &area).unwrap(), exts);

        area.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0]);
        area.extend_from_slice(&[12, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let mask = exts.mask() | (1 << 10) | (1 << 12);
        let parsed = parse(mask, &area).unwrap();
        assert_eq!(parsed.lease_fence, Some(fence()));
        assert_eq!(parsed.skipped_advisory_mask, (1 << 10) | (1 << 12));
        assert_eq!(parsed.mask(), exts.mask());
        assert_eq!(parsed.encoded_len(), exts.encoded_len());
    }

    #[test]
    fn lease_fence_rejects_wrong_length_padding_order_mask_and_truncation() {
        let area = fence_area();
        for wrong_len in [0u16, 11, 13, 16] {
            let mut bad = area.clone();
            bad[2..4].copy_from_slice(&wrong_len.to_le_bytes());
            assert_eq!(
                parse(EXT_LEASE_FENCE, &bad),
                Err("tlv: wrong value length"),
                "len {wrong_len}"
            );
        }
        assert_eq!(parse(EXT_LEASE_FENCE, &area[..8]), Err("tlv: record value truncated"));
        assert_eq!(
            parse(EXT_LEASE_FENCE, &area[..area.len() - 1]),
            Err("tlv: area length is not a multiple of 8")
        );
        let mut trailing = area.clone();
        trailing.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(
            parse(EXT_LEASE_FENCE, &trailing),
            Err("tlv: record type out of order")
        );
        let mut reserved = area.clone();
        reserved[1] = 1;
        assert_eq!(parse(EXT_LEASE_FENCE, &reserved), Err("tlv: nonzero reserved byte"));
        assert_eq!(parse(EXT_SACK_NACK, &area), Err("tlv: record type not in mask"));
        assert_eq!(parse(EXT_LEASE_FENCE, &[]), Err("tlv: set bit has no record"));
        assert_eq!(
            parse(EXT_DEADLINE | EXT_LEASE_FENCE, &area),
            Err("tlv: set bit has no record")
        );

        let mut out_of_order = Vec::new();
        push_record(&mut out_of_order, 8, &[0u8; LEN_SACK_NACK]);
        push_record(&mut out_of_order, 7, &fence().to_bytes());
        assert_eq!(
            parse(EXT_LEASE_FENCE | EXT_SACK_NACK, &out_of_order),
            Err("tlv: record type out of order")
        );
        let mut duplicate = area.clone();
        duplicate.extend_from_slice(&area);
        assert_eq!(
            parse(EXT_LEASE_FENCE, &duplicate),
            Err("tlv: duplicate record type")
        );
    }

    #[test]
    fn lease_fence_validation_rejects_stale_future_and_mismatched_contexts() {
        let fence = LeaseFence { client_id: 7, lease_generation: 5 };
        assert_eq!(fence.validate(Some(7), Some(5), Some(7)), Ok(()));
        assert_eq!(fence.validate(Some(7), None, None), Ok(()));

        let stale = LeaseFence { lease_generation: 4, ..fence };
        assert_eq!(
            stale.validate(Some(7), Some(5), Some(7)).unwrap_err().ename(),
            "stale lease generation"
        );
        let future = LeaseFence { lease_generation: 6, ..fence };
        assert_eq!(
            future.validate(Some(7), Some(5), Some(7)).unwrap_err().ename(),
            "invalid lease generation"
        );
        let wrong_client = LeaseFence { client_id: 8, ..fence };
        assert_eq!(
            wrong_client.validate(Some(7), Some(5), Some(7)).unwrap_err().ename(),
            "permission denied"
        );
        assert_eq!(
            fence.validate(None, Some(5), Some(7)).unwrap_err().ename(),
            "permission denied"
        );
        assert_eq!(
            fence.validate(Some(7), Some(5), Some(8)).unwrap_err().ename(),
            "permission denied"
        );
    }
}
