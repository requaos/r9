//! The sealed `9P2000.aead` multi-lane mux shared by `r9term` and `cpusrv`.
//!
//! One packet is a 28-byte header, an optional extension TLV area, a 16-byte
//! Keyed BLAKE3 Header MAC, a ChaCha20 ciphertext body and, when the body is
//! non-empty, a 32-byte Payload MAC.  The header and TLV area are authenticated
//! by the Header MAC; the Payload MAC covers every byte before it.  The body's
//! parameter block uses ChaCha20 counter 0 and data page `i` counter
//! `1 + 64 * i`, including a short final chunk. Only counted bytes travel.
//!
//! The lane is not part of the sealed packet.  On a stream transport the mux
//! writes one lane byte before the packet and reads it before the four-byte
//! `Size`, which is the only framing addition this module makes; a mesh route
//! header carries the same byte on a datagram transport.
//!
//! Generation zero is the forward bootstrap.  [`SealedAeadMux::cutover_reverse_term`]
//! binds `H_0`, the CPU session id, the server epoch and the session's
//! `term_cap_nonce` into a fresh forward-secret sub-secret, derives every lane
//! again at generation one and zeroizes the generation-zero keys.  The
//! physical send/receive directions never swap: a nonce is therefore never
//! reused, because its key and its generation changed while its sequence
//! counter restarted at zero.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use crypto::key::Key;
use crypto::lane::{self, Direction, LaneKeys, MeshLane, ReplayWindow, TransportSemantics};
use crypto::mac::{Blake3, blake3_keyed};
use ds::bulk::{self, Layout};
use zeroize::Zeroizing;

/// The fixed envelope header length.
pub const HEADER_LEN: usize = 28;
/// The truncated Header MAC length.
pub const HEADER_MAC_LEN: usize = 16;
/// The Payload MAC length.
pub const PAYLOAD_MAC_LEN: usize = 32;
/// The smallest complete packet: the header and its Header MAC.
pub const MIN_PACKET_LEN: usize = HEADER_LEN + HEADER_MAC_LEN;
/// The RFC's structural ceiling on a negotiated msize.
pub const MAX_MSIZE_CEILING: u32 = 16 * 1024 * 1024;
/// The reserved tag for version, re-key and exchange traffic.
pub const NOTAG: u16 = 0xFFFF;
/// Feature bit: datagram sliding-window Metadata/BulkPage semantics.
pub const FEAT_DATAGRAM_WINDOW: u32 = 1 << 0;
/// Feature bit: reliable BulkPage ACK/NACK and retransmission.
pub const FEAT_SACK_NACK: u32 = 1 << 1;
/// `Tack`: a standalone BulkPage transport acknowledgement request.
pub const RATTACH: u8 = 105;
pub const RWALK: u8 = 111;
pub const ROPEN: u8 = 113;
pub const RCREATE: u8 = 115;
pub const RCOMPOUND: u8 = 131;
pub const TACK: u8 = 142;
/// `Rack`: a standalone BulkPage transport acknowledgement reply.
pub const RACK: u8 = 143;
/// `EXT_DEADLINE`: an 8-byte relative nanosecond budget.
pub const EXT_DEADLINE: u16 = 1 << 0;
/// `EXT_CAP_TOKEN`: the per-session reverse-attach capability.
pub const EXT_CAP_TOKEN: u16 = 1 << 1;
/// `EXT_QID_VOLATILITY`: class, lease generation and granted mode.
pub const EXT_QID_VOLATILITY: u16 = 1 << 2;
/// `EXT_STREAM_PRIO`: stream priority and credit.
pub const EXT_STREAM_PRIO: u16 = 1 << 3;
/// `EXT_OBINARY`: the zero-length binary-open marker.
pub const EXT_OBINARY: u16 = 1 << 4;
/// `EXT_SACK_NACK`: the advisory standalone BulkPage ACK/NACK record.
pub const EXT_SACK_NACK: u16 = 1 << 8;
/// Every extension bit this mux knows.
pub const EXT_KNOWN: u16 = EXT_DEADLINE
    | EXT_CAP_TOKEN
    | EXT_QID_VOLATILITY
    | EXT_STREAM_PRIO
    | EXT_OBINARY
    | EXT_BULK_LAYOUT
    | EXT_SACK_NACK;
pub const EXT_BULK_LAYOUT: u16 = 1 << 6;
/// The `EXT_DEADLINE` value length.
pub const LEN_DEADLINE: usize = 8;
/// The `EXT_SACK_NACK` value length.
pub const LEN_SACK_NACK: usize = 24;
/// The padded 32-byte `EXT_SACK_NACK` TLV record length.
pub const RECORD_SACK_NACK: usize = 32;
/// The mandatory zone: an unknown bit here fails closed.
pub const EXT_MANDATORY_MASK: u16 = 0x00FF;
/// The advisory zone: unknown bits here are structurally validated and skipped.
pub const EXT_ADVISORY_MASK: u16 = 0xFF00;
/// One data page.
const PAGE_LEN: usize = 4096;
/// One data page is this many ChaCha20 64-byte blocks.
const PAGE_BLOCKS: usize = PAGE_LEN / 64;
/// The size of the `EXT_CAP_TOKEN` value.
const CAP_TOKEN_LEN: usize = 32;

/// The authenticated frame flags at header byte 7.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    /// Nonvolatile data eligible for page chunks; the last chunk may be short.
    pub const PAGE_ALIGNED: u8 = 1 << 0;
    /// The frame carries a ciphertext body and a Payload MAC.
    pub const HAS_PAYLOAD: u8 = 1 << 1;
    /// The caller mounted with soft semantics.
    pub const SOFT_MOUNT: u8 = 1 << 2;
    /// The frame is in-band re-key traffic.
    pub const REKEY_EXCHANGE: u8 = 1 << 3;

    /// Whether the flag byte is one this dialect knows.
    pub fn validate(flags: u8) -> Result<(), MuxError> {
        let known =
            Self::PAGE_ALIGNED | Self::HAS_PAYLOAD | Self::SOFT_MOUNT | Self::REKEY_EXCHANGE;
        if flags & !known != 0 {
            return Err(MuxError::BadFlags);
        }
        if flags & Self::PAGE_ALIGNED != 0 && flags & Self::HAS_PAYLOAD == 0 {
            return Err(MuxError::BadFlags);
        }
        Ok(())
    }

    /// Whether the flags carry a payload.
    pub const fn has_payload(flags: u8) -> bool {
        flags & Self::HAS_PAYLOAD != 0
    }

    /// Whether the payload uses the 4 KiB page layout.
    pub const fn is_page_aligned(flags: u8) -> bool {
        flags & Self::PAGE_ALIGNED != 0
    }
}

/// The 28-byte sealed header.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FrameHeader {
    /// The whole packet length, including the Payload MAC.
    pub size: u32,
    /// The 9P message type.
    pub typ: u8,
    /// The 9P tag.
    pub tag: u16,
    /// The authenticated flags.
    pub flags: u8,
    /// The message's primary stateful handle, or zero.
    pub fid_handle: [u8; 8],
    /// The per-direction, per-lane sequence number.
    pub seq: u64,
    /// The extension bitmask.
    pub ext_mask: u16,
    /// The TLV area length.
    pub ext_len: u16,
}

impl FrameHeader {
    fn encode(&self, out: &mut [u8; HEADER_LEN]) {
        out[0..4].copy_from_slice(&self.size.to_le_bytes());
        out[4] = self.typ;
        out[5..7].copy_from_slice(&self.tag.to_le_bytes());
        out[7] = self.flags;
        out[8..16].copy_from_slice(&self.fid_handle);
        out[16..24].copy_from_slice(&self.seq.to_le_bytes());
        out[24..26].copy_from_slice(&self.ext_mask.to_le_bytes());
        out[26..28].copy_from_slice(&self.ext_len.to_le_bytes());
    }

    fn decode(bytes: &[u8; HEADER_LEN]) -> FrameHeader {
        FrameHeader {
            size: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            typ: bytes[4],
            tag: u16::from_le_bytes(bytes[5..7].try_into().expect("2")),
            flags: bytes[7],
            fid_handle: bytes[8..16].try_into().expect("8"),
            seq: u64::from_le_bytes(bytes[16..24].try_into().expect("8")),
            ext_mask: u16::from_le_bytes(bytes[24..26].try_into().expect("2")),
            ext_len: u16::from_le_bytes(bytes[26..28].try_into().expect("2")),
        }
    }
}

/// The `EXT_SACK_NACK` 24-byte value.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SackNack {
    pub cum_ack_seq: u64,
    pub sack_bitmap: u64,
    pub nack_seq: u64,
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

/// The extension values a packet carries.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Extensions<'a> {
    /// Relative nanosecond deadline budget.
    pub deadline: Option<u64>,
    /// The reverse-attach capability token.
    pub cap_token: Option<&'a [u8; CAP_TOKEN_LEN]>,
    /// Class, little-endian lease generation and granted mode.
    pub qid_volatility: Option<&'a [u8; 10]>,
    /// Stream priority and credit, as packed by the stream engine.
    pub stream_prio: Option<u32>,
    /// The binary-open marker.
    pub obinary: bool,
    pub bulk: Option<Layout>,
    /// The typed BulkPage SACK/NACK acknowledgement record.
    pub sack_nack: Option<SackNack>,
    /// The unknown advisory-zone bits whose records were skipped.
    pub skipped_advisory_mask: u16,
}

impl Extensions<'_> {
    /// The `ExtMask` bits these values set.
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
        if self.bulk.is_some() {
            mask |= EXT_BULK_LAYOUT;
        }
        if self.sack_nack.is_some() {
            mask |= EXT_SACK_NACK;
        }
        mask | self.skipped_advisory_mask
    }

    /// The fixed 40-byte `EXT_CAP_TOKEN` record.
    pub fn encode_cap_token(token: &[u8; CAP_TOKEN_LEN]) -> [u8; 40] {
        let mut out = [0u8; 40];
        out[0] = 1;
        out[2..4].copy_from_slice(&(CAP_TOKEN_LEN as u16).to_le_bytes());
        out[4..36].copy_from_slice(token);
        out
    }

    /// The fixed 32-byte `EXT_SACK_NACK` record.
    pub fn encode_sack_nack(value: &SackNack) -> [u8; RECORD_SACK_NACK] {
        let mut out = [0u8; RECORD_SACK_NACK];
        out[0] = EXT_SACK_NACK.trailing_zeros() as u8;
        out[2..4].copy_from_slice(&(LEN_SACK_NACK as u16).to_le_bytes());
        out[4..4 + LEN_SACK_NACK].copy_from_slice(&value.to_bytes());
        out
    }
}

/// A refused mux operation.  Every error closes the mux.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MuxError {
    /// A previous failure closed the session.
    Closed,
    /// The transport failed.
    Io(io::ErrorKind),
    /// The caller's output buffer is too small.
    BufferTooSmall,
    /// A packet is shorter than a header and its Header MAC.
    PacketTooSmall,
    /// A packet exceeds the negotiated msize or the structural ceiling.
    PacketTooLarge,
    /// The packet size or a data count disagrees with its slice length.
    SizeMismatch,
    /// The one-byte lane tag is outside 0..=2.
    UnknownLane(u8),
    /// The opcode is not in the registry.
    UnknownOpcode(u8),
    /// The tag is zero or `NOTAG` is not legal for the opcode.
    InvalidTag,
    /// A flag bit is unknown or disagrees with the body layout.
    BadFlags,
    /// The TLV area is malformed.
    BadExtension,
    /// A known extension bit this mux does not carry.
    UnsupportedExtension(u8),
    /// A duplicate, ancient or gapped sequence number.
    ReplayOrOutOfOrder(u64),
    /// `u64::MAX` is never a transmitted sequence number.
    SequenceExhausted,
    /// The Header MAC did not verify.
    HeaderMacMismatch,
    /// The Payload MAC did not verify.
    PayloadMacMismatch,
    /// A ChaCha20 counter or a packet length overflowed.
    CounterOverflow,
    /// Only generation zero may cut over.
    AlreadyCutOver,
}

impl From<io::Error> for MuxError {
    fn from(error: io::Error) -> Self {
        MuxError::Io(error.kind())
    }
}

impl From<crypto::lane::ReplayError> for MuxError {
    fn from(error: crypto::lane::ReplayError) -> Self {
        match error {
            crypto::lane::ReplayError::SequenceExhausted => MuxError::SequenceExhausted,
            crypto::lane::ReplayError::ReplayOrOutOfOrder(seq) => MuxError::ReplayOrOutOfOrder(seq),
        }
    }
}

/// A packet whose Header and Payload MACs have verified.
pub struct VerifiedFrame<'a> {
    /// The authenticated header.
    pub header: FrameHeader,
    /// The authenticated extension values.
    pub extensions: Extensions<'a>,
    /// The decrypted body.
    pub body: &'a [u8],
}

/// Bound a claimed `Size` before reading a body byte.
pub fn frame_size(prefix: &[u8; 4], msize: u32) -> Result<usize, MuxError> {
    if msize < MIN_PACKET_LEN as u32 {
        return Err(MuxError::PacketTooSmall);
    }
    let size = u32::from_le_bytes(*prefix) as usize;
    if size < MIN_PACKET_LEN {
        return Err(MuxError::PacketTooSmall);
    }
    if size > msize.min(MAX_MSIZE_CEILING) as usize {
        return Err(MuxError::PacketTooLarge);
    }
    Ok(size)
}

/// The checked whole-packet length.
pub fn packet_len(tlv_len: usize, body_len: usize, msize: u32) -> Result<u32, MuxError> {
    let total = HEADER_LEN
        .checked_add(tlv_len)
        .and_then(|n| n.checked_add(HEADER_MAC_LEN))
        .and_then(|n| n.checked_add(body_len))
        .and_then(|n| n.checked_add(if body_len > 0 { PAYLOAD_MAC_LEN } else { 0 }))
        .ok_or(MuxError::CounterOverflow)?;
    let size = u32::try_from(total).map_err(|_| MuxError::CounterOverflow)?;
    if size > msize.min(MAX_MSIZE_CEILING) {
        return Err(MuxError::PacketTooLarge);
    }
    Ok(size)
}

fn is_known_opcode(typ: u8) -> bool {
    matches!(typ, 100..=105 | 107..=127 | 130..=139 | TACK | RACK)
}

/// Whether `NOTAG` is legal for `typ` under the negotiated feature mask.
pub fn notag_legal_for(typ: u8, features: u32) -> bool {
    matches!(typ, 100 | 101 | 102 | 103 | 116 | 117 | 118 | 119 | 130 | 131 | 132 | 133 | 138 | 139)
        || (matches!(typ, TACK | RACK) && features & FEAT_SACK_NACK != 0)
}

/// Validate the tag rules for `typ` under the negotiated feature mask.
pub fn validate_tag(typ: u8, tag: u16, features: u32) -> Result<(), MuxError> {
    if tag == 0 {
        return Err(MuxError::InvalidTag);
    }
    if matches!(typ, TACK | RACK) {
        if features & FEAT_SACK_NACK == 0 {
            return Err(MuxError::InvalidTag);
        }
        if tag != NOTAG {
            return Err(MuxError::InvalidTag);
        }
        return Ok(());
    }
    if tag == NOTAG && !notag_legal_for(typ, features) {
        return Err(MuxError::InvalidTag);
    }
    Ok(())
}

fn semantics(lane: MeshLane, datagram: bool) -> TransportSemantics {
    if datagram && lane != MeshLane::Control {
        TransportSemantics::DatagramSlidingWindow
    } else {
        TransportSemantics::ReliableOrdered
    }
}

fn check_header(header: &FrameHeader, packet_len: usize, features: u32) -> Result<(), MuxError> {
    FrameFlags::validate(header.flags)?;
    if !is_known_opcode(header.typ) {
        return Err(MuxError::UnknownOpcode(header.typ));
    }
    validate_tag(header.typ, header.tag, features)?;
    if matches!(header.typ, TACK | RACK) {
        if FrameFlags::has_payload(header.flags) {
            return Err(MuxError::BadFlags);
        }
        if header.fid_handle != [0u8; 8] || header.ext_mask & EXT_SACK_NACK == 0 {
            return Err(MuxError::BadExtension);
        }
    }
    let ext_len = header.ext_len as usize;
    if !ext_len.is_multiple_of(8) {
        return Err(MuxError::BadExtension);
    }
    if (header.ext_mask == 0) != (ext_len == 0) {
        return Err(MuxError::BadExtension);
    }
    if header.ext_mask & EXT_MANDATORY_MASK & !EXT_KNOWN != 0 {
        return Err(MuxError::UnsupportedExtension((header.ext_mask & 0xFF) as u8));
    }
    let has_payload = FrameFlags::has_payload(header.flags);
    let min_len =
        HEADER_LEN + ext_len + HEADER_MAC_LEN + if has_payload { PAYLOAD_MAC_LEN } else { 0 };
    if packet_len < min_len {
        return Err(MuxError::PacketTooSmall);
    }
    if has_payload != (packet_len > min_len) {
        return Err(MuxError::BadFlags);
    }
    if header.ext_mask & EXT_CAP_TOKEN != 0
        && header.fid_handle != [0u8; 8]
        && !matches!(header.typ, RATTACH | RWALK | ROPEN | RCREATE | RCOMPOUND)
    {
        return Err(MuxError::BadExtension);
    }
    Ok(())
}

/// Parse the TLV area strictly: records ascend, are padded to 8 bytes and
/// carry the fixed value length of their type.
fn parse_extensions(mask: u16, area: &[u8]) -> Result<Extensions<'_>, MuxError> {
    if (mask == 0) != area.is_empty() {
        return Err(MuxError::BadExtension);
    }
    let mut extensions = Extensions::default();
    let mut seen = 0u16;
    let mut pos = 0usize;
    while pos < area.len() {
        if pos + 4 > area.len() {
            return Err(MuxError::BadExtension);
        }
        let kind = area[pos];
        let reserved = area[pos + 1];
        let len = u16::from_le_bytes([area[pos + 2], area[pos + 3]]) as usize;
        if kind >= 16 {
            return Err(MuxError::BadExtension);
        }
        let bit = 1u16 << kind;
        if reserved != 0 || bit <= seen || mask & bit == 0 {
            return Err(MuxError::BadExtension);
        }
        let value_start = pos + 4;
        let value_end = value_start.checked_add(len).ok_or(MuxError::BadExtension)?;
        let record_len = (4 + len).next_multiple_of(8);
        let record_end = pos.checked_add(record_len).ok_or(MuxError::BadExtension)?;
        if record_end > area.len() {
            return Err(MuxError::BadExtension);
        }
        if area[value_end..record_end].iter().any(|byte| *byte != 0) {
            return Err(MuxError::BadExtension);
        }
        match bit {
            EXT_DEADLINE => {
                if len != LEN_DEADLINE {
                    return Err(MuxError::BadExtension);
                }
                let value = u64::from_le_bytes(
                    area[value_start..value_end]
                        .try_into()
                        .map_err(|_| MuxError::BadExtension)?,
                );
                if value == 0 {
                    return Err(MuxError::BadExtension);
                }
                extensions.deadline = Some(value);
            }
            EXT_CAP_TOKEN => {
                if len != CAP_TOKEN_LEN {
                    return Err(MuxError::BadExtension);
                }
                let token: &[u8; CAP_TOKEN_LEN] =
                    area[value_start..value_end].try_into().map_err(|_| MuxError::BadExtension)?;
                extensions.cap_token = Some(token);
            }
            EXT_QID_VOLATILITY => {
                let value: &[u8; 10] =
                    area[value_start..value_end].try_into().map_err(|_| MuxError::BadExtension)?;
                if !matches!(value[0], 0x20 | 0x40 | 0x80) {
                    return Err(MuxError::BadExtension);
                }
                extensions.qid_volatility = Some(value);
            }
            EXT_STREAM_PRIO => {
                let value =
                    area[value_start..value_end].try_into().map_err(|_| MuxError::BadExtension)?;
                extensions.stream_prio = Some(u32::from_le_bytes(value));
            }
            EXT_OBINARY => {
                if len != 0 {
                    return Err(MuxError::BadExtension);
                }
                extensions.obinary = true;
            }
            EXT_BULK_LAYOUT => {
                extensions.bulk = Some(
                    Layout::parse(&area[value_start..value_end])
                        .map_err(|_| MuxError::BadExtension)?,
                );
            }
            EXT_SACK_NACK => {
                if len != LEN_SACK_NACK {
                    return Err(MuxError::BadExtension);
                }
                let bytes: &[u8; LEN_SACK_NACK] = area[value_start..value_end]
                    .try_into()
                    .map_err(|_| MuxError::BadExtension)?;
                extensions.sack_nack = Some(SackNack::from_bytes(bytes));
            }
            _ if bit & EXT_ADVISORY_MASK != 0 => {
                extensions.skipped_advisory_mask |= bit;
            }
            _ => return Err(MuxError::UnsupportedExtension(kind)),
        }
        seen |= bit;
        pos = record_end;
    }
    if seen != mask {
        return Err(MuxError::BadExtension);
    }
    Ok(extensions)
}

/// (Parameter length, count offset) in the decrypted 9P body.
fn data_layout(typ: u8) -> Option<(usize, usize)> {
    match typ {
        117 => Some((4, 0)),         // Rread
        118 | 133 => Some((16, 12)), // Twrite, Rstream
        132 => Some((28, 20)),       // Tstream: handle[8] + stream parameters[20]
        _ => None,
    }
}

/// Check a plaintext 9P data count without trimming or interpreting the data.
pub fn validate_data_body(typ: u8, body: &[u8]) -> Result<(), MuxError> {
    let Some((params, at)) = data_layout(typ) else { return Ok(()) };
    let data_len = body.len().checked_sub(params).ok_or(MuxError::SizeMismatch)?;
    // A Tstream read or credit request has a count but no data.
    if typ == 132 && data_len == 0 {
        return Ok(());
    }
    let count = u32::from_le_bytes(body[at..at + 4].try_into().expect("count in parameters"));
    if data_len != count as usize {
        return Err(MuxError::SizeMismatch);
    }
    Ok(())
}

/// Encrypt or decrypt one body at `seq`: parameters from counter 0 and data
/// page `i` from `1 + 64 * i`.
fn crypt_body(keys: &LaneKeys, seq: u64, typ: u8, body: &mut [u8]) -> Result<(), MuxError> {
    let Some((params_len, _)) = data_layout(typ) else {
        return keys.keystream(seq, 0, body).map_err(|_| MuxError::CounterOverflow);
    };
    let (params, data) = body.split_at_mut(params_len.min(body.len()));
    keys.keystream(seq, 0, params).map_err(|_| MuxError::CounterOverflow)?;
    for (page, chunk) in data.chunks_mut(PAGE_LEN).enumerate() {
        let counter = 1 + (PAGE_BLOCKS * page) as u32;
        keys.keystream(seq, counter, chunk).map_err(|_| MuxError::CounterOverflow)?;
    }
    Ok(())
}

fn bulk_prefix(typ: u8) -> Result<usize, MuxError> {
    if !matches!(typ, 132 | 133) {
        return Err(MuxError::BadExtension);
    }
    Ok(data_layout(typ).expect("stream layout").0)
}

fn stream_opcode(direction: Direction) -> u8 {
    match direction {
        Direction::ClientToServer => 132,
        Direction::ServerToClient => 133,
    }
}

fn check_bulk_count(typ: u8, params: &[u8], logical: usize) -> Result<(), MuxError> {
    let (_, at) = data_layout(typ).ok_or(MuxError::BadExtension)?;
    if typ == 132 {
        if params[24..28] != 4u32.to_le_bytes() {
            return Err(MuxError::BadFlags);
        }
        let offset = u64::from_le_bytes(params[12..20].try_into().expect("stream offset"));
        offset.checked_add(logical as u64).ok_or(MuxError::SizeMismatch)?;
    }
    if params[at..at + 4] != (logical as u32).to_le_bytes() {
        return Err(MuxError::SizeMismatch);
    }
    Ok(())
}

fn crypt_bulk(
    keys: &LaneKeys,
    seq: u64,
    typ: u8,
    body: &mut [u8],
    layout: Layout,
) -> Result<(), MuxError> {
    let prefix = bulk_prefix(typ)?;
    if body.len() != prefix + layout.stored_len() {
        return Err(MuxError::SizeMismatch);
    }
    let (params, mut data) = body.split_at_mut(prefix);
    keys.keystream(seq, 0, params).map_err(|_| MuxError::CounterOverflow)?;
    for (i, &n) in layout.lengths().iter().enumerate() {
        let (chunk, rest) = data.split_at_mut(usize::from(n));
        if !chunk.is_empty() {
            keys.keystream(seq, 1 + (PAGE_BLOCKS * i) as u32, chunk)
                .map_err(|_| MuxError::CounterOverflow)?;
        }
        data = rest;
    }
    Ok(())
}

/// The O(1) three-lane egress scheduler: `Control > Metadata > BulkPage`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct LaneScheduler {
    pending: u8,
}

impl LaneScheduler {
    /// An empty scheduler.
    pub const fn new() -> LaneScheduler {
        LaneScheduler { pending: 0 }
    }

    /// Record one ready packet on `lane`.
    pub fn mark(&mut self, lane: MeshLane) {
        self.pending |= 1 << lane as u8;
    }

    /// The current three-bit occupancy mask.
    pub const fn pending_mask(&self) -> u8 {
        self.pending
    }

    /// Pop the highest-priority ready lane in O(1).
    pub fn next_lane(&mut self) -> Option<MeshLane> {
        if self.pending == 0 {
            return None;
        }
        let bit = self.pending.trailing_zeros() as u8;
        self.pending &= !(1 << bit);
        MeshLane::from_u8(bit)
    }
}

/// Per-lane queues drained by strict priority, each operation O(1).
pub struct LaneQueues<T> {
    lanes: [VecDeque<T>; MeshLane::COUNT],
    pending: LaneScheduler,
}

impl<T> Default for LaneQueues<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> LaneQueues<T> {
    /// Empty queues.
    pub fn new() -> Self {
        Self {
            lanes: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            pending: LaneScheduler::new(),
        }
    }

    /// Queue `item` on `lane`.
    pub fn push(&mut self, lane: MeshLane, item: T) {
        self.lanes[lane as usize].push_back(item);
        self.pending.mark(lane);
    }

    /// Pop the next item: Control before Metadata before BulkPage.
    pub fn pop(&mut self) -> Option<(MeshLane, T)> {
        while let Some(lane) = self.pending.next_lane() {
            if let Some(item) = self.lanes[lane as usize].pop_front() {
                if !self.lanes[lane as usize].is_empty() {
                    self.pending.mark(lane);
                }
                return Some((lane, item));
            }
        }
        None
    }

    /// Whether every lane is empty.
    pub fn is_empty(&self) -> bool {
        self.lanes.iter().all(VecDeque::is_empty)
    }
}

/// One end of a sealed multi-lane connection.
pub struct SealedAeadMux {
    generation: u32,
    tx_direction: Direction,
    rx_direction: Direction,
    tx_lanes: [LaneKeys; MeshLane::COUNT],
    rx_lanes: [LaneKeys; MeshLane::COUNT],
    rx_windows: [ReplayWindow; MeshLane::COUNT],
    tx_seq: [u64; MeshLane::COUNT],
    msize: u32,
    datagram: bool,
    byte_stream: bool,
    multiplexed: bool,
    features: u32,
    transcript: [u8; 32],
    closed: bool,
}

impl SealedAeadMux {
    /// Private meshsession framing: opcode 118 carries raw bytes, retaining its
    /// historical counter split at byte 16. Only the local endpoint selects this.
    pub fn bootstrap_byte_stream(
        session_secret: &[u8; 32],
        transcript: &[u8; 32],
        tx_direction: Direction,
        rx_direction: Direction,
        msize: u32,
    ) -> SealedAeadMux {
        let mut mux =
            Self::bootstrap(session_secret, transcript, tx_direction, rx_direction, msize, false);
        mux.byte_stream = true;
        mux
    }

    /// Start generation zero from the Noise `S_session` and its `H_0`.
    pub fn bootstrap(
        session_secret: &[u8; 32],
        transcript: &[u8; 32],
        tx_direction: Direction,
        rx_direction: Direction,
        msize: u32,
        datagram: bool,
    ) -> SealedAeadMux {
        Self::derive(
            session_secret,
            transcript,
            tx_direction,
            rx_direction,
            0,
            msize.max(MIN_PACKET_LEN as u32),
            datagram,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn derive(
        session_secret: &[u8; 32],
        transcript: &[u8; 32],
        tx_direction: Direction,
        rx_direction: Direction,
        generation: u32,
        msize: u32,
        datagram: bool,
    ) -> SealedAeadMux {
        let key = Key::from_bytes(*session_secret);
        let lanes = lane::derive_lanes(&key, transcript, generation);
        let (tx_lanes, rx_lanes) = match tx_direction {
            Direction::ClientToServer => (lanes.c2s, lanes.s2c),
            Direction::ServerToClient => (lanes.s2c, lanes.c2s),
        };
        SealedAeadMux {
            generation,
            tx_direction,
            rx_direction,
            tx_lanes,
            rx_lanes,
            rx_windows: [ReplayWindow::new(); MeshLane::COUNT],
            tx_seq: [0; MeshLane::COUNT],
            msize,
            datagram,
            byte_stream: false,
            multiplexed: false,
            features: 0,
            transcript: *transcript,
            closed: false,
        }
    }

    /// The current generation.
    pub const fn generation(&self) -> u32 {
        self.generation
    }

    /// The direction this end seals in.
    pub const fn tx_direction(&self) -> Direction {
        self.tx_direction
    }

    /// The direction this end opens in.
    pub const fn rx_direction(&self) -> Direction {
        self.rx_direction
    }

    /// The negotiated plain-frame size.
    pub const fn negotiated_msize(&self) -> u32 {
        self.msize
    }

    /// The negotiated feature mask; zero until set.
    pub const fn negotiated_features(&self) -> u32 {
        self.features
    }

    /// Set the negotiated feature mask for tag-gated transport messages.
    pub fn set_negotiated_features(&mut self, features: u32) {
        self.features = features;
    }

    /// Alias for [`SealedAeadMux::set_negotiated_features`].
    pub fn set_features(&mut self, features: u32) {
        self.features = features;
    }

    /// The current generation's transcript hash.
    pub const fn transcript(&self) -> &[u8; 32] {
        &self.transcript
    }

    /// Whether a failure closed this session.
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether either direction has reached the `1 << 48` re-key threshold.
    pub fn needs_rekey(&self) -> bool {
        self.tx_seq.iter().any(|seq| *seq >= 1 << 48)
    }

    /// The next sequence number on `lane`, or `SequenceExhausted`.
    fn take_seq(&mut self, lane: MeshLane) -> Result<u64, MuxError> {
        let seq = self.tx_seq[lane as usize];
        if seq == u64::MAX {
            self.fail();
            return Err(MuxError::SequenceExhausted);
        }
        self.tx_seq[lane as usize] = seq + 1;
        Ok(seq)
    }

    fn page_aligned(&self, typ: u8, body: &[u8], exts: &Extensions<'_>) -> Result<bool, MuxError> {
        if !(self.byte_stream && typ == 118) {
            validate_data_body(typ, body)?;
        }
        Ok(data_layout(typ).is_some_and(|(params, _)| body.len() > params)
            && exts.qid_volatility.is_none_or(|value| value[0] != 0x80))
    }

    /// Seal one message into `out`; `body` is copied and encrypted in place.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        ext_mask: u16,
        tlv: &[u8],
        body: &[u8],
        out: &mut [u8],
    ) -> Result<usize, MuxError> {
        if ext_mask & EXT_BULK_LAYOUT != 0 {
            return Err(MuxError::BadExtension);
        }
        self.seal_inner(lane, typ, tag, fid_handle, ext_mask, tlv, body, out, None, 0)
    }

    /// Seal one message with extra authenticated framing flags (currently the
    /// caller-set `SOFT_MOUNT` hint). The transport still computes payload and
    /// page-alignment flags itself and validates the final byte.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_with_flags(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        extra_flags: u8,
        ext_mask: u16,
        tlv: &[u8],
        body: &[u8],
        out: &mut [u8],
    ) -> Result<usize, MuxError> {
        if ext_mask & EXT_BULK_LAYOUT != 0 {
            return Err(MuxError::BadExtension);
        }
        if extra_flags & !FrameFlags::SOFT_MOUNT != 0 {
            return Err(MuxError::BadFlags);
        }
        self.seal_inner(
            lane,
            typ,
            tag,
            fid_handle,
            ext_mask,
            tlv,
            body,
            out,
            None,
            extra_flags,
        )
    }

    /// Use only for an agreed single-principal stream. Supplying scratch opts in to
    /// compression and disclosure of per-page compressibility; never use it for secrets.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_bulk(
        &mut self,
        compressor: Option<&mut bulk::lz4::Scratch>,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        ext_mask: u16,
        tlv: &[u8],
        body: &[u8],
        out: &mut [u8],
    ) -> Result<usize, MuxError> {
        if self.closed {
            return Err(MuxError::Closed);
        }
        let prefix = bulk_prefix(typ)?;
        if self.byte_stream || ext_mask & EXT_BULK_LAYOUT != 0 {
            return Err(MuxError::BadExtension);
        }
        let exts = parse_extensions(ext_mask, tlv)?;
        let eligible = self.page_aligned(typ, body, &exts)?
            && typ == stream_opcode(self.tx_direction)
            && tag != NOTAG;
        packet_len(tlv.len(), body.len(), self.msize)?;
        let lane = MeshLane::BulkPage;
        let data = &body[prefix..];
        let compressor = compressor.filter(|_| !self.multiplexed && exts.cap_token.is_none());
        let packed = if !eligible || data.len() > bulk::MAX_LOGICAL {
            None
        } else if let Some(codec) = compressor {
            codec.pack(data).map_err(|_| MuxError::BadExtension)?
        } else if let Some(layout) = Layout::sparse(data) {
            Some((layout, layout.pack_sparse(data).map_err(|_| MuxError::BadExtension)?))
        } else {
            None
        };
        let Some((layout, stored)) = packed else {
            return self.seal(lane, typ, tag, fid_handle, ext_mask, tlv, body, out);
        };
        check_bulk_count(typ, &body[..prefix], layout.logical_len())?;
        let mut area = tlv.to_vec();
        let n = layout.value_len();
        area.extend_from_slice(&[6, 0, n as u8, 0]);
        area.resize((area.len() + n).next_multiple_of(8), 0);
        layout.write(&mut area[tlv.len() + 4..]).map_err(|_| MuxError::BadExtension)?;
        let mut compact = Vec::with_capacity(prefix + stored.len());
        compact.extend_from_slice(&body[..prefix]);
        compact.extend_from_slice(&stored);
        self.seal_inner(
            lane,
            typ,
            tag,
            fid_handle,
            ext_mask | EXT_BULK_LAYOUT,
            &area,
            &compact,
            out,
            Some(layout),
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn seal_inner(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        ext_mask: u16,
        tlv: &[u8],
        body: &[u8],
        out: &mut [u8],
        layout: Option<Layout>,
        extra_flags: u8,
    ) -> Result<usize, MuxError> {
        if self.closed {
            return Err(MuxError::Closed);
        }
        if !is_known_opcode(typ) {
            self.fail();
            return Err(MuxError::UnknownOpcode(typ));
        }
        if matches!(typ, TACK | RACK) {
            if let Err(error) = validate_tag(typ, tag, self.features) {
                self.fail();
                return Err(error);
            }
            if !body.is_empty() {
                self.fail();
                return Err(MuxError::BadFlags);
            }
            if fid_handle != [0u8; 8] || ext_mask & EXT_SACK_NACK == 0 {
                self.fail();
                return Err(MuxError::BadExtension);
            }
        }
        if (ext_mask == 0) != tlv.is_empty()
            || !tlv.len().is_multiple_of(8)
            || ext_mask & !EXT_KNOWN != 0
        {
            self.fail();
            return Err(MuxError::BadExtension);
        }
        let ext_len = u16::try_from(tlv.len()).map_err(|_| {
            self.fail();
            MuxError::BadExtension
        })?;
        let size = match packet_len(tlv.len(), body.len(), self.msize) {
            Ok(size) => size as usize,
            Err(error) => {
                self.fail();
                return Err(error);
            }
        };
        if out.len() < size {
            return Err(MuxError::BufferTooSmall);
        }
        let page_aligned = if layout.is_some() {
            true
        } else {
            parse_extensions(ext_mask, tlv)
                .and_then(|exts| self.page_aligned(typ, body, &exts))
                .inspect_err(|_| self.fail())?
        };
        if matches!(typ, 132 | 133) && ext_mask & EXT_CAP_TOKEN != 0 {
            self.multiplexed = true;
        }
        let seq = self.take_seq(lane)?;
        let has_payload = !body.is_empty();
        let mut flags = 0u8;
        if has_payload {
            flags |= FrameFlags::HAS_PAYLOAD;
        }
        if page_aligned {
            flags |= FrameFlags::PAGE_ALIGNED;
        }
        flags |= extra_flags;
        FrameFlags::validate(flags).map_err(|_| {
            self.fail();
            MuxError::BadFlags
        })?;
        let header =
            FrameHeader { size: size as u32, typ, tag, flags, fid_handle, seq, ext_mask, ext_len };
        let mut encoded = [0u8; HEADER_LEN];
        header.encode(&mut encoded);
        out[..HEADER_LEN].copy_from_slice(&encoded);
        let hdr_end = HEADER_LEN + tlv.len();
        out[HEADER_LEN..hdr_end].copy_from_slice(tlv);
        let ct_start = hdr_end + HEADER_MAC_LEN;
        let ct_end = ct_start + body.len();
        let header_mac = self.tx_lanes[lane as usize].header_mac(&out[..hdr_end]);
        out[hdr_end..ct_start].copy_from_slice(&header_mac);
        out[ct_start..ct_end].copy_from_slice(body);
        let keys = &self.tx_lanes[lane as usize];
        let encrypted = &mut out[ct_start..ct_end];
        let result = match layout {
            Some(layout) => crypt_bulk(keys, seq, typ, encrypted, layout),
            None => crypt_body(keys, seq, typ, encrypted),
        };
        if let Err(error) = result {
            self.fail();
            return Err(error);
        }
        if has_payload {
            let payload_mac = self.tx_lanes[lane as usize].payload_mac(&out[..ct_end]);
            out[ct_end..size].copy_from_slice(&payload_mac);
        }
        Ok(size)
    }

    /// Open one packet on `lane`: Header MAC, replay check, TLVs, Payload MAC
    /// and then decryption.  Any failure closes the mux.
    pub fn open<'a>(
        &mut self,
        lane: MeshLane,
        packet: &'a mut [u8],
    ) -> Result<VerifiedFrame<'a>, MuxError> {
        if self.closed {
            return Err(MuxError::Closed);
        }
        match self.open_inner(lane, packet, None) {
            Ok(frame) => Ok(frame),
            Err(error) => {
                self.fail();
                Err(error)
            }
        }
    }

    /// Accept a sparse stream or its exact-length fallback. The header remains wire-sized.
    pub fn open_bulk<'a>(
        &mut self,
        packet: &'a mut [u8],
        expanded: &'a mut Vec<u8>,
        allow_lz4: bool,
    ) -> Result<VerifiedFrame<'a>, MuxError> {
        if self.closed {
            return Err(MuxError::Closed);
        }
        self.open_inner(MeshLane::BulkPage, packet, Some((expanded, allow_lz4)))
            .inspect_err(|_| self.fail())
    }

    fn open_inner<'a>(
        &mut self,
        lane: MeshLane,
        packet: &'a mut [u8],
        expanded: Option<(&'a mut Vec<u8>, bool)>,
    ) -> Result<VerifiedFrame<'a>, MuxError> {
        let size = packet.len();
        if size < MIN_PACKET_LEN {
            return Err(MuxError::PacketTooSmall);
        }
        if size > self.msize.min(MAX_MSIZE_CEILING) as usize {
            return Err(MuxError::PacketTooLarge);
        }
        let prefix: [u8; 4] = packet[..4].try_into().expect("4");
        if frame_size(&prefix, self.msize)? != size {
            return Err(MuxError::SizeMismatch);
        }
        let header = FrameHeader::decode((&packet[..HEADER_LEN]).try_into().expect("28"));
        check_header(&header, size, self.features)?;
        let hdr_end = HEADER_LEN + header.ext_len as usize;
        let ct_start = hdr_end + HEADER_MAC_LEN;
        if size < ct_start {
            return Err(MuxError::PacketTooSmall);
        }
        self.rx_windows[lane as usize].check(header.seq, semantics(lane, self.datagram))?;
        let header_mac: &[u8; HEADER_MAC_LEN] = packet[hdr_end..ct_start].try_into().expect("16");
        self.rx_lanes[lane as usize]
            .verify_header_mac(&packet[..hdr_end], header_mac)
            .map_err(|_| MuxError::HeaderMacMismatch)?;
        let has_payload = FrameFlags::has_payload(header.flags);
        let ct_end = if has_payload {
            size.checked_sub(PAYLOAD_MAC_LEN).ok_or(MuxError::PacketTooSmall)?
        } else {
            ct_start
        };
        if ct_end < ct_start {
            return Err(MuxError::PacketTooSmall);
        }
        if has_payload {
            let payload_mac: &[u8; PAYLOAD_MAC_LEN] = packet[ct_end..size].try_into().expect("32");
            self.rx_lanes[lane as usize]
                .verify_payload_mac(&packet[..ct_end], payload_mac)
                .map_err(|_| MuxError::PayloadMacMismatch)?;
        }
        let (control, rest) = packet.split_at_mut(ct_start);
        let extensions = parse_extensions(header.ext_mask, &control[HEADER_LEN..hdr_end])?;
        let body = &mut rest[..ct_end - ct_start];
        let keys = &self.rx_lanes[lane as usize];
        let body: &[u8] = if let Some(layout) = extensions.bulk {
            let (dest, allow_lz4) = expanded.ok_or(MuxError::UnsupportedExtension(6))?;
            if self.byte_stream
                || header.typ != stream_opcode(self.rx_direction)
                || header.tag == NOTAG
                || header.flags & FrameFlags::REKEY_EXCHANGE != 0
                || !FrameFlags::is_page_aligned(header.flags)
                || extensions.qid_volatility.is_some_and(|v| v[0] == 0x80)
                || (layout.flags() & bulk::LZ4 != 0
                    && (!allow_lz4 || self.multiplexed || extensions.cap_token.is_some()))
            {
                return Err(MuxError::BadExtension);
            }
            let prefix = bulk_prefix(header.typ)?;
            packet_len(
                header.ext_len as usize - (4 + layout.value_len()).next_multiple_of(8),
                prefix + layout.logical_len(),
                self.msize,
            )?;
            crypt_bulk(keys, header.seq, header.typ, body, layout)?;
            let (params, data) = body.split_at(prefix);
            check_bulk_count(header.typ, params, layout.logical_len())?;
            let restored = bulk::lz4::expand(&layout, data).map_err(|_| MuxError::BadExtension)?;
            dest.clear();
            dest.extend_from_slice(params);
            dest.extend_from_slice(&restored);
            dest
        } else {
            if has_payload {
                crypt_body(keys, header.seq, header.typ, body)?;
            }
            body
        };
        if FrameFlags::is_page_aligned(header.flags)
            != self.page_aligned(header.typ, body, &extensions)?
        {
            return Err(MuxError::BadFlags);
        }
        if matches!(header.typ, 132 | 133) && extensions.cap_token.is_some() {
            self.multiplexed = true;
        }
        self.rx_windows[lane as usize].commit(header.seq);
        Ok(VerifiedFrame { header, extensions, body })
    }

    /// Cut over to generation one for the reverse `/mnt/term` mount.
    ///
    /// `H_rev` and `S_role_flip` bind the forward transcript, the allocated
    /// CPU session and its nonce to a fresh PRK.  The physical directions stay
    /// pinned; every lane's key and generation change and its sequence counter
    /// restarts, so no `(key, nonce)` pair can repeat.  The generation-zero
    /// keys are zeroized before this returns.
    pub fn cutover_reverse_term(
        &mut self,
        h0: &[u8; 32],
        session_secret: &[u8; 32],
        cpu_session_id: u32,
        server_epoch: u16,
        term_cap_nonce: &[u8; 16],
    ) -> Result<[u8; 32], MuxError> {
        if self.closed {
            return Err(MuxError::Closed);
        }
        if self.generation != 0 {
            return Err(MuxError::AlreadyCutOver);
        }
        let mut bind = [0u8; 32 + 4 + 2 + 16];
        bind[..32].copy_from_slice(h0);
        bind[32..36].copy_from_slice(&cpu_session_id.to_le_bytes());
        bind[36..38].copy_from_slice(&server_epoch.to_le_bytes());
        bind[38..54].copy_from_slice(term_cap_nonce);

        let mut rev = Blake3::new();
        rev.update(b"r9cpu reverse cutover");
        rev.update(&bind);
        let h_rev = rev.finalize();

        let mut flip = Zeroizing::new([0u8; 15 + 54]);
        flip[..15].copy_from_slice(b"r9cpu role flip");
        flip[15..].copy_from_slice(&bind);
        let s_role_flip = Zeroizing::new(blake3_keyed(session_secret, &flip[..]));

        let mut cap = [0u8; 14 + 32];
        cap[..14].copy_from_slice(b"r9cpu term cap");
        cap[14..].copy_from_slice(&h_rev);
        let expected_term_cap = blake3_keyed(&s_role_flip, &cap);

        let key = Key::from_bytes(*s_role_flip);
        let lanes = lane::derive_lanes(&key, &h_rev, 1);
        let (tx_lanes, rx_lanes) = match self.tx_direction {
            Direction::ClientToServer => (lanes.c2s, lanes.s2c),
            Direction::ServerToClient => (lanes.s2c, lanes.c2s),
        };

        for keys in &mut self.tx_lanes {
            keys.zeroize();
        }
        for keys in &mut self.rx_lanes {
            keys.zeroize();
        }
        self.tx_lanes = tx_lanes;
        self.rx_lanes = rx_lanes;
        self.rx_windows = [ReplayWindow::new(); MeshLane::COUNT];
        self.tx_seq = [0; MeshLane::COUNT];
        self.generation = 1;
        self.transcript = h_rev;
        Ok(expected_term_cap)
    }

    /// The single failure path: zeroize every lane and close.
    pub fn fail(&mut self) {
        for keys in &mut self.tx_lanes {
            keys.zeroize();
        }
        for keys in &mut self.rx_lanes {
            keys.zeroize();
        }
        self.rx_windows = [ReplayWindow::new(); MeshLane::COUNT];
        self.tx_seq = [0; MeshLane::COUNT];
        self.closed = true;
    }

    /// The orderly teardown: the same zeroize-and-close path as a failure.
    pub fn zeroize_all(&mut self) {
        self.fail();
    }
}

/// Write one lane tag followed by its sealed packet.
pub fn write_lane_frame<W: Write>(
    writer: &mut W,
    lane: MeshLane,
    packet: &[u8],
) -> Result<(), MuxError> {
    writer.write_all(&[lane as u8])?;
    writer.write_all(packet)?;
    writer.flush()?;
    Ok(())
}

/// Read one lane tag and its sealed packet, bounded by `msize`.
pub fn read_lane_frame<R: Read>(
    reader: &mut R,
    buffer: &mut [u8],
    msize: u32,
) -> Result<Option<(MeshLane, usize)>, MuxError> {
    let mut lane = [0u8; 1];
    loop {
        match reader.read(&mut lane) {
            Ok(0) => return Ok(None),
            Ok(1) => break,
            Ok(_) => unreachable!("a one-byte read returns at most one byte"),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(MuxError::Io(error.kind())),
        }
    }
    let lane = MeshLane::from_u8(lane[0]).ok_or(MuxError::UnknownLane(lane[0]))?;
    read_exact(reader, &mut buffer[..4])?;
    let prefix: [u8; 4] = buffer[..4].try_into().expect("4");
    let size = frame_size(&prefix, msize)?;
    if buffer.len() < size {
        return Err(MuxError::BufferTooSmall);
    }
    read_exact(reader, &mut buffer[4..size])?;
    Ok(Some((lane, size)))
}

fn read_exact<R: Read>(reader: &mut R, buffer: &mut [u8]) -> Result<(), MuxError> {
    let mut filled = 0usize;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => return Err(MuxError::Io(io::ErrorKind::UnexpectedEof)),
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(MuxError::Io(error.kind())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [0x44; 32];
    const TRANSCRIPT: [u8; 32] = [0x55; 32];

    fn pair() -> (SealedAeadMux, SealedAeadMux) {
        let client = SealedAeadMux::bootstrap(
            &SECRET,
            &TRANSCRIPT,
            Direction::ClientToServer,
            Direction::ServerToClient,
            65_536,
            false,
        );
        let server = SealedAeadMux::bootstrap(
            &SECRET,
            &TRANSCRIPT,
            Direction::ServerToClient,
            Direction::ClientToServer,
            65_536,
            false,
        );
        (client, server)
    }

    fn sealed(client: &mut SealedAeadMux, lane: MeshLane, typ: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 65_536];
        let size = client.seal(lane, typ, 7, [0; 8], 0, &[], body, &mut out).unwrap();
        out.truncate(size);
        out
    }

    #[test]
    fn sealed_frames_round_trip_across_every_lane() {
        let (mut client, mut server) = pair();
        for lane in MeshLane::ALL {
            let mut packet = sealed(&mut client, lane, 116, &[1, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0]);
            let frame = server.open(lane, &mut packet).unwrap();
            assert_eq!(frame.header.seq, 0, "each lane starts at zero");
            assert_eq!(frame.header.typ, 116);
            assert_eq!(frame.body[..4], [1, 0, 0, 0]);
            assert!(!server.is_closed());
        }
    }

    fn expect_err(result: Result<VerifiedFrame<'_>, MuxError>, want: MuxError) {
        match result {
            Ok(_) => panic!("expected {want:?}, got a verified frame"),
            Err(error) => assert_eq!(error, want),
        }
    }

    const DATA_CASES: [(u8, usize, usize); 4] =
        [(117, 4, 0), (118, 16, 12), (132, 28, 20), (133, 16, 12)];

    fn counted(params: usize, at: usize, n: usize) -> Vec<u8> {
        let mut body = vec![0x5a; params + n];
        body[at..at + 4].copy_from_slice(&(n as u32).to_le_bytes());
        if params == 28 {
            body[24..28].copy_from_slice(&4u32.to_le_bytes()); // STREAM_DATA
        }
        body[params + n.saturating_sub(2)..].fill(0);
        body
    }

    #[test]
    fn exact_data_lengths_flags_and_ciphertext_across_chunk_boundaries() {
        let (mut client, mut server) = pair();
        let lane = MeshLane::BulkPage;
        let keys = lane::derive_lanes(&Key::from_bytes(SECRET), &TRANSCRIPT, 0);
        let mut seq = 0;
        for (typ, params, at) in DATA_CASES {
            for n in [0, 1, 63, 64, 65, 4095, 4096, 4097, 8193] {
                let body = counted(params, at, n);
                let mut packet = sealed(&mut client, lane, typ, &body);
                assert_eq!(packet.len(), 76 + params + n);
                assert_eq!(packet[7], if n == 0 { 2 } else { 3 });
                let mut expected = body.clone();
                let key = &keys.c2s[lane as usize];
                key.keystream(seq, 0, &mut expected[..params]).unwrap();
                // A continuous data stream advances by exactly 64 blocks per page.
                key.keystream(seq, 1, &mut expected[params..]).unwrap();
                assert_eq!(&packet[44..44 + body.len()], expected);
                let frame = server.open(lane, &mut packet).unwrap();
                assert_eq!(frame.body, body);
                assert_eq!(frame.header.seq, seq);
                seq += 1;
            }
        }
    }

    #[test]
    fn sparse_zero_writes_are_not_reads_and_skipped_chunks_keep_their_position() {
        let (mut client, mut server) = pair();
        let keys = lane::derive_lanes(&Key::from_bytes(SECRET), &TRANSCRIPT, 0);
        let mut expanded = Vec::new();
        for (seq, (typ, prefix, at, n)) in
            [(132, 28, 20, 4096), (132, 28, 20, 8195)].into_iter().enumerate()
        {
            let mut body = counted(prefix, at, n);
            body[prefix..prefix + 4096].fill(0);
            let mut wire = vec![0; 16384];
            let size = client.seal_bulk(None, typ, 7, [0; 8], 0, &[], &body, &mut wire).unwrap();
            let tlv_len = if n == 4096 { 16 } else { 24 };
            assert_eq!(size, 76 + prefix + tlv_len + n - 4096);
            assert_eq!(wire[7], 3);
            if n > 4096 {
                let mut expected = body[prefix + 4096..].to_vec();
                keys.c2s[MeshLane::BulkPage as usize]
                    .keystream(seq as u64, 65, &mut expected)
                    .unwrap();
                assert_eq!(wire[44 + tlv_len + prefix..size - 32], expected);
            }
            let frame = server.open_bulk(&mut wire[..size], &mut expanded, false).unwrap();
            assert_eq!(frame.extensions.bulk.unwrap().logical_len(), n);
            assert_eq!(frame.body, body);
        }
    }

    #[test]
    fn sparse_requires_opt_in_and_authentication_before_expansion() {
        let (mut client, mut server) = pair();
        let mut body = counted(28, 20, 4096);
        body[28..].fill(0);
        let mut wire = vec![0; 8192];
        let size = client.seal_bulk(None, 132, 7, [0; 8], 0, &[], &body, &mut wire).unwrap();
        wire.truncate(size);
        let mut legacy = pair().1;
        expect_err(
            legacy.open(MeshLane::BulkPage, &mut wire.clone()),
            MuxError::UnsupportedExtension(6),
        );
        wire[size - 1] ^= 1;
        let mut out = vec![0x5a];
        expect_err(server.open_bulk(&mut wire, &mut out, false), MuxError::PayloadMacMismatch);
        assert_eq!(out, [0x5a]);
        assert!(server.is_closed());
    }

    #[test]
    fn bulk_compression_is_independent_and_requires_both_peers_to_opt_in() {
        let (mut client, mut server) = pair();
        let mut scratch = bulk::lz4::Scratch::new().unwrap();
        let mut body = counted(16, 12, 3 * PAGE_LEN + 3);
        body[16..16 + PAGE_LEN].fill(0);
        let mut state = 7u64;
        for b in &mut body[16 + 2 * PAGE_LEN..16 + 3 * PAGE_LEN] {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            *b = (state >> 56) as u8;
        }
        let mut packet = vec![0; 65536];
        let credit = [3, 0, 4, 0, 0, 128, 0, 128];
        let n = server
            .seal_bulk(
                Some(&mut scratch),
                133,
                7,
                [0; 8],
                EXT_STREAM_PRIO,
                &credit,
                &body,
                &mut packet,
            )
            .unwrap();
        packet.truncate(n);
        let mut sparse_only = pair().0;
        let mut out = vec![];
        expect_err(
            sparse_only.open_bulk(&mut packet.clone(), &mut out, false),
            MuxError::BadExtension,
        );
        assert!(out.is_empty());
        let frame = client.open_bulk(&mut packet, &mut out, true).unwrap();
        let layout = frame.extensions.bulk.unwrap();
        assert_eq!(frame.extensions.stream_prio, Some(0x8000_8000));
        assert_eq!(layout.flags(), bulk::ZERO | bulk::LZ4);
        assert_eq!(layout.lengths()[0], 0);
        assert!((1..4096).contains(&layout.lengths()[1]));
        assert_eq!(layout.lengths()[2..], [4096, 3]);
        assert_eq!(frame.body, body);
        assert_eq!(n, 76 + 16 + credit.len() + 24 + layout.stored_len());
    }

    #[test]
    fn stream_token_disables_compression_in_both_directions() {
        let (mut client, mut server) = pair();
        let mut scratch = bulk::lz4::Scratch::new().unwrap();
        let mut wire = vec![0; 8192];
        let token = Extensions::encode_cap_token(&[9; 32]);
        let body = counted(28, 20, 4096);
        let n = client
            .seal_bulk(Some(&mut scratch), 132, 7, [0; 8], EXT_CAP_TOKEN, &token, &body, &mut wire)
            .unwrap();
        assert_eq!(n, 76 + 40 + body.len());
        server.open(MeshLane::BulkPage, &mut wire[..n]).unwrap();
        let response = counted(16, 12, 4096);
        let n = server
            .seal_bulk(Some(&mut scratch), 133, 7, [0; 8], 0, &[], &response, &mut wire)
            .unwrap();
        assert_eq!(n, 76 + response.len());
        assert_eq!(client.open(MeshLane::BulkPage, &mut wire[..n]).unwrap().body, response);
    }

    #[test]
    fn volatile_and_unprofitable_streams_use_the_ordinary_layout() {
        let (mut client, mut server) = pair();
        for volatile in [false, true] {
            let mut body = counted(16, 12, 4096);
            let mut tlv = vec![];
            if volatile {
                body[16..].fill(0);
                tlv.extend([2, 0, 10, 0, 0x80]);
                tlv.resize(16, 0);
            }
            let mut wire = vec![0; 8192];
            let mask = if volatile { EXT_QID_VOLATILITY } else { 0 };
            let n = server.seal_bulk(None, 133, 7, [0; 8], mask, &tlv, &body, &mut wire).unwrap();
            let frame = client.open(MeshLane::BulkPage, &mut wire[..n]).unwrap();
            assert_eq!(frame.body, body);
            assert!(frame.extensions.bulk.is_none());
        }
    }

    #[test]
    fn tstream_read_count_does_not_allocate_or_mark_data() {
        let (mut client, mut server) = pair();
        let mut read = counted(28, 20, 0);
        read[20..24].copy_from_slice(&65536u32.to_le_bytes());
        let mut packet = sealed(&mut client, MeshLane::BulkPage, 132, &read);
        assert_eq!(packet.len(), 76 + 28);
        let frame = server.open(MeshLane::BulkPage, &mut packet).unwrap();
        assert_eq!(frame.header.flags, FrameFlags::HAS_PAYLOAD);
        assert_eq!(frame.body, read);
    }

    #[test]
    fn volatility_changes_eligibility_but_not_data_counters_or_msize() {
        let lane = MeshLane::BulkPage;
        let mask = EXT_QID_VOLATILITY | EXT_STREAM_PRIO;
        let data = counted(16, 12, 4097);
        let mut tlv = [0; 24];
        tlv[..4].copy_from_slice(&[2, 0, 10, 0]);
        tlv[16..].copy_from_slice(&[3, 0, 4, 0, 1, 2, 3, 4]);
        let size = 76 + tlv.len() + data.len();
        let mut packet = vec![0; size];
        let (mut base, _) = pair();
        let plain = sealed(&mut base, lane, 133, &data);
        for class in [0x20, 0x40, 0x80] {
            tlv[4] = class;
            let (mut client, mut server) = pair();
            client.msize = size as u32;
            server.msize = size as u32;
            assert_eq!(client.seal(lane, 133, 7, [0; 8], mask, &tlv, &data, &mut packet), Ok(size));
            assert_eq!(&packet[68..68 + data.len()], &plain[44..44 + data.len()]);
            let frame = server.open(lane, &mut packet).unwrap();
            assert_eq!(frame.body, data);
            assert_eq!(frame.extensions.stream_prio, Some(0x04030201));
            assert_eq!(frame.extensions.mask(), mask);
            assert_eq!(FrameFlags::is_page_aligned(frame.header.flags), class != 0x80);
            let over = counted(16, 12, 4098);
            assert_eq!(
                client.seal(lane, 133, 7, [0; 8], mask, &tlv, &over, &mut packet),
                Err(MuxError::PacketTooLarge)
            );
        }
    }

    #[test]
    fn authenticated_page_flag_must_match_the_counted_data() {
        let lane = MeshLane::Metadata;
        for n in [0, 1] {
            let (mut client, mut server) = pair();
            let mut packet = sealed(&mut client, lane, 117, &counted(4, 0, n));
            packet[7] ^= FrameFlags::PAGE_ALIGNED;
            let keys = &client.tx_lanes[lane as usize];
            let header_mac = keys.header_mac(&packet[..HEADER_LEN]);
            packet[HEADER_LEN..MIN_PACKET_LEN].copy_from_slice(&header_mac);
            let end = packet.len() - PAYLOAD_MAC_LEN;
            let mac = keys.payload_mac(&packet[..end]);
            packet[end..].copy_from_slice(&mac);
            expect_err(server.open(lane, &mut packet), MuxError::BadFlags);
            assert!(server.is_closed());
        }
    }

    #[test]
    fn aead_userland_unknown_advisory_records_skip_cleanly() {
        let mask = EXT_STREAM_PRIO | (1 << 10);
        let mut area = Vec::new();
        area.extend_from_slice(&[3, 0, 4, 0, 0x78, 0x56, 0x34, 0x12]);
        area.extend_from_slice(&[10, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let exts = parse_extensions(mask, &area)
            .expect("an unknown advisory record is skipped after strict framing checks");
        assert_eq!(exts.stream_prio, Some(0x1234_5678));
        assert_eq!(exts.skipped_advisory_mask, 1 << 10);
        assert_eq!(exts.mask(), mask);

        let mut reserved = area.clone();
        reserved[9] = 1;
        assert_eq!(parse_extensions(mask, &reserved), Err(MuxError::BadExtension));
        let mut padding = vec![3, 0, 4, 0, 0x78, 0x56, 0x34, 0x12];
        padding.extend_from_slice(&[10, 0, 1, 0, 0xA5, 1, 0, 0]);
        assert_eq!(parse_extensions(mask, &padding), Err(MuxError::BadExtension));
        let mut truncated = area.clone();
        truncated[10] = 7;
        assert_eq!(parse_extensions(mask, &truncated), Err(MuxError::BadExtension));
        assert_eq!(parse_extensions(mask, &area[..area.len() - 1]), Err(MuxError::BadExtension));
        assert_eq!(parse_extensions(EXT_STREAM_PRIO, &area), Err(MuxError::BadExtension));
        let mut out_of_order = Vec::new();
        out_of_order.extend_from_slice(&[11, 0, 0, 0, 0, 0, 0, 0]);
        out_of_order.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            parse_extensions((1 << 10) | (1 << 11), &out_of_order),
            Err(MuxError::BadExtension)
        );
        assert_eq!(
            parse_extensions(mask | (1 << 12), &area),
            Err(MuxError::BadExtension)
        );
        assert_eq!(
            parse_extensions(mask, &{
                let mut outside = area.clone();
                outside[8] = 16;
                outside
            }),
            Err(MuxError::BadExtension)
        );
    }

    #[test]
    fn stream_extensions_require_known_classes_exact_lengths_and_zero_padding() {
        let mut records = [0; 24];
        records[..5].copy_from_slice(&[2, 0, 10, 0, 0x80]);
        records[16..20].copy_from_slice(&[3, 0, 4, 0]);
        let mask = EXT_QID_VOLATILITY | EXT_STREAM_PRIO;
        for (index, value) in [(2, 9), (4, 0x10), (14, 1), (18, 3)] {
            let mut bad = records;
            bad[index] = value;
            assert_eq!(parse_extensions(mask, &bad), Err(MuxError::BadExtension));
        }
    }

    #[test]
    fn truncated_parameters_and_mismatched_counts_fail_before_delivery() {
        let lane = MeshLane::BulkPage;
        for (typ, params, at) in DATA_CASES {
            let short = vec![0; params - 1];
            assert_eq!(validate_data_body(typ, &short), Err(MuxError::SizeMismatch));
            for count in [1u32, 4097, u32::MAX] {
                let (mut client, mut server) = pair();
                let mut body = counted(params, at, 4096);
                body[params + 1..].fill(0);
                let mut packet = sealed(&mut client, lane, typ, &body);
                // Authenticate a peer's incorrect count, including legacy zero padding.
                for (i, byte) in count.to_le_bytes().iter().enumerate() {
                    packet[44 + at + i] ^= body[at + i] ^ byte;
                }
                let end = packet.len() - PAYLOAD_MAC_LEN;
                let mac = client.tx_lanes[lane as usize].payload_mac(&packet[..end]);
                packet[end..].copy_from_slice(&mac);
                expect_err(server.open(lane, &mut packet), MuxError::SizeMismatch);
                assert!(server.is_closed());

                body[at..at + 4].copy_from_slice(&count.to_le_bytes());
                packet.fill(0xaa);
                assert_eq!(
                    client.seal(lane, typ, 7, [0; 8], 0, &[], &body, &mut packet),
                    Err(MuxError::SizeMismatch)
                );
                assert!(packet.iter().all(|&byte| byte == 0xaa));
                assert!(client.is_closed());
            }
        }
    }

    #[test]
    fn header_mac_tampering_fails_closed() {
        let (mut client, mut server) = pair();
        let mut packet =
            sealed(&mut client, MeshLane::Metadata, 110, &[2, 0, 0, 0, 3, 0, 0, 0, 0, 0]);
        packet[6] ^= 0x01;
        expect_err(server.open(MeshLane::Metadata, &mut packet), MuxError::HeaderMacMismatch);
        assert!(server.is_closed());
        expect_err(server.open(MeshLane::Metadata, &mut packet), MuxError::Closed);
    }

    #[test]
    fn payload_mac_tampering_fails_closed() {
        let (mut client, mut server) = pair();
        let mut packet = sealed(&mut client, MeshLane::BulkPage, 118, &counted(16, 12, 2));
        *packet.last_mut().unwrap() ^= 0x80;
        expect_err(server.open(MeshLane::BulkPage, &mut packet), MuxError::PayloadMacMismatch);
        assert!(server.is_closed());
    }

    #[test]
    fn replaying_a_sequence_number_fails_closed() {
        let (mut client, mut server) = pair();
        let original = sealed(&mut client, MeshLane::Control, 108, &[7, 0]);
        let mut first = original.clone();
        server.open(MeshLane::Control, &mut first).unwrap();
        let mut replay = original;
        expect_err(server.open(MeshLane::Control, &mut replay), MuxError::ReplayOrOutOfOrder(0));
        assert!(server.is_closed());
    }

    #[test]
    fn cutover_epoch_bumps_every_key_and_rejects_replayed_generation_zero_frames() {
        let (mut client, mut server) = pair();
        let old = sealed(&mut client, MeshLane::Metadata, 116, &[1, 0, 0, 0]);
        let nonce = [0xAB; 16];
        let client_cap = client.cutover_reverse_term(&TRANSCRIPT, &SECRET, 7, 4, &nonce).unwrap();
        let server_cap = server.cutover_reverse_term(&TRANSCRIPT, &SECRET, 7, 4, &nonce).unwrap();
        assert_eq!(client_cap, server_cap);
        assert_eq!(client.generation(), 1);
        assert_eq!(server.generation(), 1);
        assert_eq!(client.tx_direction(), Direction::ClientToServer);
        assert_eq!(server.tx_direction(), Direction::ServerToClient);

        let mut future = sealed(&mut client, MeshLane::Metadata, 116, &[9, 0, 0, 0]);
        assert_eq!(u64::from_le_bytes(future[16..24].try_into().expect("8")), 0);
        let frame = server.open(MeshLane::Metadata, &mut future).expect("generation one");
        assert_eq!(frame.header.seq, 0);
        assert_eq!(frame.body[..4], [9, 0, 0, 0]);

        let mut replay = old;
        expect_err(server.open(MeshLane::Control, &mut replay), MuxError::HeaderMacMismatch);

        let (mut fresh_client, mut fresh_server) = pair();
        let mut packet = sealed(&mut fresh_client, MeshLane::Metadata, 116, &[1, 0, 0, 0]);
        fresh_server.cutover_reverse_term(&TRANSCRIPT, &SECRET, 7, 4, &nonce).unwrap();
        expect_err(fresh_server.open(MeshLane::Metadata, &mut packet), MuxError::HeaderMacMismatch);
    }

    #[test]
    fn cutover_is_single_use_and_advances_the_transcript() {
        let (mut client, _server) = pair();
        let before = *client.transcript();
        let nonce = [0x01; 16];
        client.cutover_reverse_term(&TRANSCRIPT, &SECRET, 1, 2, &nonce).unwrap();
        assert_ne!(*client.transcript(), before);
        assert_eq!(
            client.cutover_reverse_term(&TRANSCRIPT, &SECRET, 1, 2, &nonce),
            Err(MuxError::AlreadyCutOver)
        );
    }

    #[test]
    fn priority_drain_is_strict_and_constant_time() {
        let mut scheduler = LaneScheduler::new();
        scheduler.mark(MeshLane::BulkPage);
        scheduler.mark(MeshLane::Metadata);
        scheduler.mark(MeshLane::Control);
        assert_eq!(scheduler.pending_mask(), 0b111);
        assert_eq!(scheduler.next_lane(), Some(MeshLane::Control));
        assert_eq!(scheduler.next_lane(), Some(MeshLane::Metadata));
        assert_eq!(scheduler.next_lane(), Some(MeshLane::BulkPage));
        assert_eq!(scheduler.next_lane(), None);

        let mut queues = LaneQueues::new();
        queues.push(MeshLane::BulkPage, 3);
        queues.push(MeshLane::Metadata, 2);
        queues.push(MeshLane::Control, 1);
        queues.push(MeshLane::BulkPage, 4);
        assert_eq!(queues.pop(), Some((MeshLane::Control, 1)));
        assert_eq!(queues.pop(), Some((MeshLane::Metadata, 2)));
        assert_eq!(queues.pop(), Some((MeshLane::BulkPage, 3)));
        assert_eq!(queues.pop(), Some((MeshLane::BulkPage, 4)));
        assert!(queues.is_empty());
    }

    #[test]
    fn lane_framing_round_trips_and_bounds_the_size() {
        let (mut client, mut server) = pair();
        let packet = sealed(&mut client, MeshLane::BulkPage, 118, &counted(16, 12, 16));
        let mut wire = Vec::new();
        write_lane_frame(&mut wire, MeshLane::BulkPage, &packet).unwrap();
        let mut buffer = vec![0u8; 65_536];
        let mut cursor = io::Cursor::new(wire);
        let (lane, size) = read_lane_frame(&mut cursor, &mut buffer, 65_536).unwrap().unwrap();
        assert_eq!(lane, MeshLane::BulkPage);
        server.open(lane, &mut buffer[..size]).unwrap();

        let mut short = [0u8; MIN_PACKET_LEN - 1];
        short[..4].copy_from_slice(&((MIN_PACKET_LEN as u32) - 1).to_le_bytes());
        let prefix: [u8; 4] = short[..4].try_into().unwrap();
        assert!(frame_size(&prefix, 65_536).is_err());
    }

    #[test]
    fn capability_extension_is_authenticated_and_parsed() {
        let (mut client, mut server) = pair();
        let cap = [0x5A; 32];
        let tlv = Extensions::encode_cap_token(&cap);
        let mut packet = vec![0u8; 65_536];
        let size = client
            .seal(
                MeshLane::Metadata,
                104,
                1,
                [0; 8],
                EXT_CAP_TOKEN,
                &tlv,
                &[
                    2, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 6, 0, b'a', b'l', b'i', b'c', b'e',
                    0, 0,
                ],
                &mut packet,
            )
            .unwrap();
        let frame = server.open(MeshLane::Metadata, &mut packet[..size]).unwrap();
        assert_eq!(frame.extensions.cap_token, Some(&cap));
        assert_eq!(frame.header.ext_mask, EXT_CAP_TOKEN);
    }

    #[test]
    fn named_reply_capability_extension_carries_a_stateful_handle() {
        let (mut client, mut server) = pair();
        let cap = [0x6B; 32];
        let tlv = Extensions::encode_cap_token(&cap);
        let handle = 0x1122_3344_5566_7788u64.to_le_bytes();
        let body = [0u8; 16];
        for typ in [RATTACH, RWALK, ROPEN, RCREATE, RCOMPOUND] {
            let mut packet = vec![0u8; 65_536];
            let size = client
                .seal(MeshLane::Metadata, typ, 1, handle, EXT_CAP_TOKEN, &tlv, &body, &mut packet)
                .unwrap();
            let frame = server.open(MeshLane::Metadata, &mut packet[..size]).unwrap();
            assert_eq!(frame.extensions.cap_token, Some(&cap));
            assert_eq!(frame.header.fid_handle, handle);
        }
        let mut packet = vec![0u8; 65_536];
        let size = client
            .seal(MeshLane::Metadata, 104, 1, handle, EXT_CAP_TOKEN, &tlv, &body, &mut packet)
            .unwrap();
        assert!(matches!(
            server.open(MeshLane::Metadata, &mut packet[..size]),
            Err(MuxError::BadExtension)
        ));
    }

    fn sack_nack() -> SackNack {
        SackNack {
            cum_ack_seq: 0x0102_0304_0506_0708,
            sack_bitmap: 0x1112_1314_1516_1718,
            nack_seq: u64::MAX,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    const SACK_NACK_RECORD_HEX: &str =
        "0800180008070605040302011817161514131211ffffffffffffffff00000000";

    #[test]
    fn sack_nack_extension_round_trips_and_skips_later_advisory_bits() {
        let value = sack_nack();
        let record = Extensions::encode_sack_nack(&value);
        assert_eq!(record.len(), RECORD_SACK_NACK);
        assert_eq!(LEN_SACK_NACK, 24);
        assert_eq!(RECORD_SACK_NACK, 32);
        assert_eq!(hex(&record), SACK_NACK_RECORD_HEX);
        assert_eq!(SackNack::from_bytes(&value.to_bytes()), value);

        let mut area = record.to_vec();
        area.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 0]);
        area.extend_from_slice(&[10, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
        let mask = EXT_SACK_NACK | (1 << 9) | (1 << 10);
        let exts = parse_extensions(mask, &area).unwrap();
        assert_eq!(exts.sack_nack, Some(value));
        assert_eq!(exts.skipped_advisory_mask, (1 << 9) | (1 << 10));
        assert_eq!(exts.mask(), mask);
    }

    #[test]
    fn sack_nack_extension_rejects_wrong_lengths_truncation_and_nonzero_padding() {
        let record = Extensions::encode_sack_nack(&sack_nack());
        for wrong_len in [0u16, 23, 25, 32] {
            let mut bad = record;
            bad[2..4].copy_from_slice(&wrong_len.to_le_bytes());
            if wrong_len != 24 {
                assert_eq!(
                    parse_extensions(EXT_SACK_NACK, &bad),
                    Err(MuxError::BadExtension),
                    "len {wrong_len}"
                );
            }
        }
        assert_eq!(parse_extensions(EXT_SACK_NACK, &record[..24]), Err(MuxError::BadExtension));
        assert_eq!(parse_extensions(EXT_SACK_NACK, &record[..31]), Err(MuxError::BadExtension));
        let mut padding = record;
        padding[31] = 1;
        assert_eq!(parse_extensions(EXT_SACK_NACK, &padding), Err(MuxError::BadExtension));
        let mut reserved = record;
        reserved[1] = 1;
        assert_eq!(parse_extensions(EXT_SACK_NACK, &reserved), Err(MuxError::BadExtension));
        assert_eq!(parse_extensions(EXT_SACK_NACK, &[]), Err(MuxError::BadExtension));
    }

    #[test]
    fn tack_and_rack_tags_require_the_negotiated_sack_feature() {
        assert!(validate_tag(TACK, NOTAG, FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK).is_ok());
        assert!(validate_tag(RACK, NOTAG, FEAT_SACK_NACK).is_ok());
        assert_eq!(validate_tag(TACK, NOTAG, 0), Err(MuxError::InvalidTag));
        assert_eq!(
            validate_tag(TACK, NOTAG, FEAT_DATAGRAM_WINDOW),
            Err(MuxError::InvalidTag)
        );
        assert_eq!(
            validate_tag(RACK, NOTAG, FEAT_DATAGRAM_WINDOW),
            Err(MuxError::InvalidTag)
        );
        assert_eq!(validate_tag(TACK, 7, FEAT_SACK_NACK), Err(MuxError::InvalidTag));
        assert_eq!(validate_tag(142, NOTAG, FEAT_SACK_NACK), Ok(()));
        assert_eq!(validate_tag(143, NOTAG, FEAT_SACK_NACK), Ok(()));
        assert_eq!(validate_tag(116, NOTAG, 0), Ok(()));
        assert_eq!(validate_tag(104, NOTAG, 0), Err(MuxError::InvalidTag));
        assert_eq!(validate_tag(116, 0, 0), Err(MuxError::InvalidTag));

        let record = Extensions::encode_sack_nack(&sack_nack());
        let (mut client, mut server) = pair();
        let mut rejected = vec![0u8; 256];
        assert_eq!(
            client.seal(
                MeshLane::Metadata,
                TACK,
                NOTAG,
                [0; 8],
                EXT_SACK_NACK,
                &record,
                &[],
                &mut rejected
            ),
            Err(MuxError::InvalidTag)
        );
        assert!(client.is_closed());

        let (mut client, mut _server) = pair();
        client.set_negotiated_features(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK);
        let mut out = vec![0u8; 256];
        let n = client
            .seal(MeshLane::Metadata, TACK, NOTAG, [0; 8], EXT_SACK_NACK, &record, &[], &mut out)
            .unwrap();
        assert_eq!(n, 76);
        // A peer that did not negotiate the feature refuses the same frame.
        let mut wire = out[..n].to_vec();
        expect_err(server.open(MeshLane::Metadata, &mut wire), MuxError::InvalidTag);
        assert!(server.is_closed());
    }

    #[test]
    fn tack_and_rack_require_zero_handle_empty_body_and_sack_record() {
        let features = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK;
        let record = Extensions::encode_sack_nack(&sack_nack());
        let mut out = vec![0u8; 256];

        let (mut client, _) = pair();
        client.set_negotiated_features(features);
        assert_eq!(
            client.seal(
                MeshLane::Metadata,
                TACK,
                NOTAG,
                [1; 8],
                EXT_SACK_NACK,
                &record,
                &[],
                &mut out
            ),
            Err(MuxError::BadExtension)
        );

        let (mut client, _) = pair();
        client.set_negotiated_features(features);
        assert_eq!(
            client.seal(
                MeshLane::Metadata,
                TACK,
                NOTAG,
                [0; 8],
                EXT_SACK_NACK,
                &record,
                &[1],
                &mut out
            ),
            Err(MuxError::BadFlags)
        );

        let (mut client, _) = pair();
        client.set_negotiated_features(features);
        assert_eq!(
            client.seal(MeshLane::Metadata, RACK, NOTAG, [0; 8], 0, &[], &[], &mut out),
            Err(MuxError::BadExtension)
        );

        let (mut client, _) = pair();
        client.set_negotiated_features(features);
        assert_eq!(
            client.seal(
                MeshLane::Metadata,
                RACK,
                NOTAG,
                [0; 8],
                EXT_SACK_NACK,
                &record,
                &[],
                &mut out
            ),
            Ok(76)
        );
    }

    #[test]
    fn standalone_ack_is_a_byte_exact_76_byte_metadata_record() {
        let value = sack_nack();
        let record = Extensions::encode_sack_nack(&value);
        let (mut client, mut server) = pair();
        let features = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK;
        client.set_negotiated_features(features);
        server.set_negotiated_features(features);
        let mut out = vec![0u8; 128];
        let n = client
            .seal(MeshLane::Metadata, TACK, NOTAG, [0; 8], EXT_SACK_NACK, &record, &[], &mut out)
            .unwrap();
        assert_eq!(n, 76);
        assert_eq!(
            packet_len(RECORD_SACK_NACK, 0, 76),
            Ok(76)
        );
        assert_eq!(packet_len(RECORD_SACK_NACK, 0, 75), Err(MuxError::PacketTooLarge));
        out.truncate(n);
        assert_eq!(
            hex(&out[..HEADER_LEN]),
            "4c0000008effff000000000000000000000000000000000000012000"
        );
        assert_eq!(&out[HEADER_LEN..HEADER_LEN + 32], &record);
        let keys = lane::derive_lanes(&Key::from_bytes(SECRET), &TRANSCRIPT, 0);
        let mac = keys.c2s[MeshLane::Metadata as usize].header_mac(&out[..60]);
        assert_eq!(&out[60..76], &mac);
        let mut wire = out.clone();
        let frame = server.open(MeshLane::Metadata, &mut wire).unwrap();
        assert_eq!(frame.header.typ, TACK);
        assert_eq!(frame.header.tag, NOTAG);
        assert_eq!(frame.header.flags, 0);
        assert_eq!(frame.header.fid_handle, [0; 8]);
        assert_eq!(frame.header.ext_mask, EXT_SACK_NACK);
        assert_eq!(frame.header.ext_len, 32);
        assert_eq!(frame.extensions.sack_nack, Some(value));
        assert!(frame.body.is_empty());
    }

    #[test]
    fn a_second_short_read_is_not_treated_as_eof() {
        struct Chunked {
            bytes: Vec<u8>,
            at: usize,
        }
        impl Read for Chunked {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.at == self.bytes.len() {
                    return Ok(0);
                }
                let n = (self.bytes.len() - self.at).min(buf.len()).min(1);
                buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
                self.at += n;
                Ok(n)
            }
        }
        let (mut client, _server) = pair();
        let packet = sealed(&mut client, MeshLane::Control, 108, &[9, 0]);
        let mut wire = vec![MeshLane::Control as u8];
        wire.extend_from_slice(&packet);
        let mut cursor = Chunked { bytes: wire, at: 0 };
        let mut buffer = vec![0u8; 65_536];
        let (lane, size) = read_lane_frame(&mut cursor, &mut buffer, 65_536).unwrap().unwrap();
        assert_eq!((lane, size), (MeshLane::Control, packet.len()));
    }
}
