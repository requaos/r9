//! chan — the `9P2000.aead` envelope: the fixed header, the packet MAC and
//! the sealed body (WIRE-01, WIRE-03, WIRE-05; D-06, D-07, D-08, D-22).
//!
//! # The header (D-06)
//!
//! 28 bytes, in the RFC section 4.1 order and all multi-byte fields little
//! endian: `Size(4) Type(1) Tag(2) FrameFlags(1) FidHandle(8) SeqNonce(8)
//! ExtMask(2) ExtTLVs Length(2)`. [`wire`] uses the offsets below.
//!
//! # What the MACs cover (DIST-13, RFC §4.2)
//!
//! The 16-byte Header MAC covers the header and the TLV area. When
//! `HAS_PAYLOAD` is set, the trailing 32-byte Payload MAC covers everything
//! before it, including the Header MAC and ciphertext. The
//! receiver verifies the Header MAC before parsing TLVs or allocating any
//! payload buffer, and the `FrameFlags` byte and `ExtTLVs Length` are
//! authenticated by it.
//!
//! [`transport`] handles handshake, framing, replay checks and re-keying.
//! [`tlv`] and [`msg`] encode extensions and message bodies respectively;
//! [`crate::fid`] interprets the handle and stateless capability.

pub mod ingress;
pub mod msg;
pub mod reliability;
pub mod tlv;
pub mod transport;
pub mod wire;

pub use ingress::{IngressReject, IngressStage};
pub use reliability::{
    AckApply, AckScope, DEFAULT_MAX_RETAINED_BYTES, MAX_RETAINED_BYTES_CEILING, NackLimiter,
    ReceiveOutcome, ReceiveTracker, ReliableReceiver, ReliabilityError, RetainedStore,
    RttEstimator, TransportIdentity, WINDOW_MAX_UNACKED, ack_floor, sack_nack_is_canonical,
    sack_seq_for_bit, sanitize_sack_bitmap,
};

pub use transport::{
    Closed, ExchangeStep, Handshake, REKEY_ACK_TIMEOUT_MS, REKEY_AFTER_PACKETS, Role, SealError,
    SendHalf, Session, SessionExchange, TransportConfig, open_packet, seal_packet,
};

/// The fixed envelope header length (D-06).
pub const HEADER_LEN: usize = 28;

/// The Payload MAC length in bytes (RFC §4.2).
pub const PAYLOAD_MAC_LEN: usize = 32;
/// The Header MAC length in bytes: the 16-byte truncation of keyed BLAKE3
/// under `"r9 hdr mac"` (RFC §4.2).
pub const HEADER_MAC_LEN: usize = 16;
/// Payload MAC length used by the packet tracer.
pub const MAC_LEN: usize = PAYLOAD_MAC_LEN;

/// The RFC's structural ceiling on a negotiated msize (16 MiB).
pub const MAX_MSIZE_CEILING: u32 = 16 * 1024 * 1024;

/// The RFC's in-band re-key auth fid (RFC §4.3): `NOFID - 2`.
pub const AFID_REKEY: u32 = 0xFFFF_FFFD;
/// The RFC's active-handle register inside `Tcompound` (RFC §4.3).
pub const FID_CURRENT: u32 = 0xFFFF_FFFE;
/// The null / unauthenticated fid sentinel (RFC §4.3).
pub const NOFID: u32 = 0xFFFF_FFFF;

/// The reserved tag of version, re-key and in-band exchange traffic.
pub const NOTAG: u16 = 0xFFFF;
/// The bit that separates client request tags from server callbacks.
pub const SERVER_TAG_BIT: u16 = 0x8000;

/// Whether `tag` is a client-initiated request tag (`0x0001..=0x7FFF`).
pub const fn is_client_tag(tag: u16) -> bool {
    tag != 0 && (tag & SERVER_TAG_BIT) == 0
}

/// Whether `tag` is a server-initiated callback tag (`0x8000..=0xFFFE`).
pub const fn is_server_callback_tag(tag: u16) -> bool {
    (tag & SERVER_TAG_BIT) != 0 && tag != NOTAG
}

/// The optional 40-byte mesh overlay routing shim (RFC §4.1).
pub const MESH_ROUTE_HDR_LEN: usize = 40;

/// The mandatory ExtMask zone: an unknown bit here fails closed (RFC §4.5).
pub const EXT_MANDATORY_MASK: u16 = 0x00FF;
/// The advisory ExtMask zone: an unknown record here is skipped (RFC §4.5).
pub const EXT_ADVISORY_MASK: u16 = 0xFF00;

/// The dialect version string (D-17).
pub const VERSION_AEAD: &[u8] = b"9P2000.aead";

/// `Size` offset: the whole packet length, little-endian (D-06).
pub const OFF_SIZE: usize = 0;
/// `Type` offset: the 9P message type (D-06).
pub const OFF_TYPE: usize = 4;
/// `Tag` offset: the 9P tag, little-endian (D-06).
pub const OFF_TAG: usize = 5;
/// Authenticated `FrameFlags` offset (RFC §4.3).
pub const OFF_FLAGS: usize = 7;
/// Alias for the flags byte; it is not padding.
pub const OFF_PAD: usize = OFF_FLAGS;
/// `FidHandle` offset: the 8-byte handle (D-06).
pub const OFF_FIDHANDLE: usize = 8;
/// `SeqNonce` offset: the per-direction sequence number (D-06, D-08).
pub const OFF_SEQ: usize = 16;
/// `ExtMask` offset: the extension bitmask (D-06).
pub const OFF_EXTMASK: usize = 24;
/// `ExtTLVs Length` offset: the TLV area length (D-06).
pub const OFF_EXTLEN: usize = 26;

/// The 4 KiB page unit of every data body (D-09).
pub const PAGE_LEN: usize = 4096;

/// The smallest complete packet: the header and the 16-byte Header MAC, with
/// no payload (RFC §4.2).
pub const MIN_PACKET_LEN: usize = HEADER_LEN + HEADER_MAC_LEN;

/// `EXT_DEADLINE` (P1): the deadline extension bit; value 8 bytes.
pub const EXT_DEADLINE: u16 = 1 << 0;
/// `EXT_CAP_TOKEN` (P1): the per-user capability token; value 32 bytes.
pub const EXT_CAP_TOKEN: u16 = 1 << 1;
/// `EXT_QID_VOLATILITY` (P1): the volatility class record.
pub const EXT_QID_VOLATILITY: u16 = 1 << 2;
/// `EXT_STREAM_PRIO` (P1): the stream priority record; value 4 bytes.
pub const EXT_STREAM_PRIO: u16 = 1 << 3;
/// `EXT_OBINARY` (P1): the binary-open marker; value 0 bytes.
pub const EXT_OBINARY: u16 = 1 << 4;
/// `EXT_STATELESS_CAP` (RFC §4.5): the capability TLV bit; value 36 bytes.
pub const EXT_STATELESS_CAP: u16 = 1 << 5;
/// Mandatory explicit chunk lengths for opted-in bulk streams.
pub const EXT_BULK_LAYOUT: u16 = 1 << 6;
/// Locked mandatory lease-fence record bit (P5A; not recognized until P5A).
pub const EXT_LEASE_FENCE: u16 = 1 << 7;
/// Locked advisory BulkPage SACK/NACK record bit (P1).
pub const EXT_SACK_NACK: u16 = 1 << 8;
/// Locked advisory page-manifest record bit (P4A).
pub const EXT_PAGE_MANIFEST: u16 = 1 << 9;
/// Locked advisory detached-session resume selector bit (OD-12); value 32 bytes.
pub const EXT_RESUME_SELECTOR: u16 = 1 << 10;
/// Advisory 16-byte operation ID for AEAD mutations (plan 06-21).
pub const EXT_OPERATION_ID: u16 = 1 << 11;
/// Advisory canonical `R9DSMIG\0` ticket presented with a certified
/// `TRECLAIM(LIVE_SWAP)` batch (plan 06-22, D-26).
pub const EXT_MIGRATION_TICKET: u16 = 1 << 15;
/// Every mandatory `ExtMask` bit this dialect knows.
pub const EXT_KNOWN: u16 = 0x00FF;
