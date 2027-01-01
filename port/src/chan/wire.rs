//! The 28-byte header, framing bounds, opcode registry and packet types.
//!
//! Every multi-byte field is little-endian and sits at the offset the parent
//! module pins. `Size` bounds the frame. Decoding a header for structural
//! or replay checks does not authenticate it; the transport verifies MACs.
//!
//! # Why a field-by-field codec (Pitfall 1, D-04)
//!
//! The header is written and read field by field with `to_le_bytes` and
//! `from_le_bytes`.  The wire bytes are the type's contract, not its memory
//! layout, so the compiler's layout rules never enter the envelope and the
//! module stays inside `port`'s per-module forbid.

use crate::features::{
    FEAT_BURST_FENCED_WRITES, FEAT_OPERATION_ID, FEAT_PAGE_MANIFEST, FEAT_SACK_NACK, FeatureMask,
};

use super::{
    EXT_KNOWN, EXT_LEASE_FENCE, EXT_MANDATORY_MASK, EXT_OPERATION_ID, EXT_PAGE_MANIFEST, EXT_RESUME_SELECTOR,
    EXT_SACK_NACK, EXT_STATELESS_CAP, HEADER_LEN, HEADER_MAC_LEN, MAX_MSIZE_CEILING,
    MESH_ROUTE_HDR_LEN, MIN_PACKET_LEN, NOTAG, OFF_EXTLEN, OFF_EXTMASK, OFF_FIDHANDLE, OFF_FLAGS,
    OFF_SEQ, OFF_SIZE, OFF_TAG, OFF_TYPE, PAYLOAD_MAC_LEN,
};

/// The fixed 28-byte envelope header (D-06).
///
/// `size` includes the Header MAC and any Payload MAC. `typ` is a
/// registry opcode ([`opcode_name`]); `fid_handle`
/// is the message's primary handle (or all zero with a capability TLV);
/// `seq` is the per-direction sequence number; `ext_mask` is the `ExtMask`
/// bitmask and `ext_len` the length of the `ExtTLVs` area that follows the
/// header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The whole packet length, including the MAC.
    pub size: u32,
    /// The 9P message type.
    pub typ: u8,
    /// The 9P tag, little-endian.
    pub tag: u16,
    /// The authenticated `FrameFlags` byte (RFC §4.3).
    pub flags: u8,
    /// The 8-byte handle field.
    pub fid_handle: [u8; 8],
    /// The per-direction sequence number.
    pub seq: u64,
    /// The extension bitmask.
    pub ext_mask: u16,
    /// The TLV area length that follows the header.
    pub ext_len: u16,
}

impl Header {
    /// Write every field at its pinned offset, little-endian.
    pub fn encode(&self, out: &mut [u8; HEADER_LEN]) {
        out[OFF_SIZE..OFF_SIZE + 4].copy_from_slice(&self.size.to_le_bytes());
        out[OFF_TYPE] = self.typ;
        out[OFF_TAG..OFF_TAG + 2].copy_from_slice(&self.tag.to_le_bytes());
        out[OFF_FLAGS] = self.flags;
        out[OFF_FIDHANDLE..OFF_FIDHANDLE + 8].copy_from_slice(&self.fid_handle);
        out[OFF_SEQ..OFF_SEQ + 8].copy_from_slice(&self.seq.to_le_bytes());
        out[OFF_EXTMASK..OFF_EXTMASK + 2].copy_from_slice(&self.ext_mask.to_le_bytes());
        out[OFF_EXTLEN..OFF_EXTLEN + 2].copy_from_slice(&self.ext_len.to_le_bytes());
    }

    /// Read fields at fixed offsets without validating or authenticating them.
    pub fn decode(bytes: &[u8; HEADER_LEN]) -> Header {
        Header {
            size: u32::from_le_bytes(
                bytes[OFF_SIZE..OFF_SIZE + 4].try_into().expect("the Size slice is 4 bytes"),
            ),
            typ: bytes[OFF_TYPE],
            tag: u16::from_le_bytes(
                bytes[OFF_TAG..OFF_TAG + 2].try_into().expect("the Tag slice is 2 bytes"),
            ),
            flags: bytes[OFF_FLAGS],
            fid_handle: bytes[OFF_FIDHANDLE..OFF_FIDHANDLE + 8]
                .try_into()
                .expect("the FidHandle slice is 8 bytes"),
            seq: u64::from_le_bytes(
                bytes[OFF_SEQ..OFF_SEQ + 8].try_into().expect("the SeqNonce slice is 8 bytes"),
            ),
            ext_mask: u16::from_le_bytes(
                bytes[OFF_EXTMASK..OFF_EXTMASK + 2].try_into().expect("the ExtMask slice is 2 bytes"),
            ),
            ext_len: u16::from_le_bytes(
                bytes[OFF_EXTLEN..OFF_EXTLEN + 2].try_into().expect("the ExtTLVs Length slice is 2 bytes"),
            ),
        }
    }
}

/// Bound a claimed `Size` before any body byte is read (T-04-11).
///
/// The lower bound is [`MIN_PACKET_LEN`] (44) — the header plus the 16-byte
/// Header MAC with an empty body — and the upper bound is the negotiated
/// msize, itself capped at [`MAX_MSIZE_CEILING`] (RFC §4.3).  `frame_one` in
/// `devmnt` applies the same discipline with its plain-9P lower bound.
pub fn frame_size(prefix: &[u8; 4], msize: u32) -> crate::Result<usize> {
    if msize < MIN_PACKET_LEN as u32 {
        return Err("chan: negotiated msize below the minimum packet");
    }
    let size = u32::from_le_bytes(*prefix);
    if (size as usize) < MIN_PACKET_LEN {
        return Err("chan: runt packet");
    }
    let cap = msize.min(MAX_MSIZE_CEILING);
    if size > cap {
        return Err("chan: packet exceeds negotiated msize");
    }
    Ok(size as usize)
}

/// The checked whole-packet length the encoder writes into `Size`.
///
/// Count header, TLVs and Header MAC, plus the body and 32-byte Payload MAC
/// only for a nonempty body. The arithmetic is checked, and the result must fit
/// the `u32` `Size` field and the negotiated msize — no length is narrowed
/// with a silent cast.
pub fn packet_len(tlv_len: usize, body_len: usize, msize: u32) -> crate::Result<u32> {
    let total = HEADER_LEN
        .checked_add(tlv_len)
        .and_then(|n| n.checked_add(HEADER_MAC_LEN))
        .and_then(|n| n.checked_add(body_len))
        .and_then(|n| n.checked_add(if body_len > 0 { PAYLOAD_MAC_LEN } else { 0 }))
        .ok_or("chan: packet length overflows usize")?;
    let size = u32::try_from(total).map_err(|_| "chan: packet exceeds the 32-bit size field")?;
    let cap = msize.min(MAX_MSIZE_CEILING);
    if size > cap {
        return Err("chan: packet exceeds negotiated msize");
    }
    Ok(size)
}

/// Useful bytes remaining after the sealed envelope, padded TLVs and fixed
/// fields for an explicit extension set (P1.1/P5A.4 capacity accounting).
pub fn data_capacity_with(msize: u32, typ: u8, exts: &super::tlv::Exts<'_>) -> u32 {
    let Some(prefix) = super::msg::prefix_len(typ) else { return 0 };
    let overhead = packet_len(exts.encoded_len(), prefix, u32::MAX).unwrap_or(u32::MAX);
    msize.min(MAX_MSIZE_CEILING).saturating_sub(overhead)
}

/// Useful bytes remaining after the sealed envelope, padded TLVs and fixed
/// fields, reserving the worst-case `EXT_PAGE_MANIFEST` record when the
/// feature is negotiated.
pub fn data_capacity_with_manifest(
    msize: u32,
    typ: u8,
    volatile: bool,
    page_manifest: bool,
) -> u32 {
    let Some(prefix) = super::msg::prefix_len(typ) else { return 0 };
    let exts = super::tlv::Exts {
        qid_volatility: volatile.then_some(super::tlv::QidVolatility {
            class: 0x80, lease_gen: 0, granted_mode: 0,
        }),
        stream_prio: (typ == RSTREAM).then_some(0),
        ..Default::default()
    };
    let mut overhead = packet_len(exts.encoded_len(), prefix, u32::MAX).unwrap_or(u32::MAX);
    if page_manifest {
        let worst = u32::try_from(super::tlv::RECORD_PAGE_MANIFEST_WORST).unwrap_or(u32::MAX);
        overhead = overhead.saturating_add(worst);
    }
    msize.min(MAX_MSIZE_CEILING).saturating_sub(overhead)
}

/// Useful bytes remaining for a fenced write frame under `features`.
pub fn data_capacity_for_features(
    msize: u32,
    typ: u8,
    volatile: bool,
    features: FeatureMask,
) -> u32 {
    let operation_id = [1u8; super::tlv::LEN_OPERATION_ID];
    let exts = super::tlv::Exts {
        qid_volatility: volatile.then_some(super::tlv::QidVolatility {
            class: 0x80, lease_gen: 0, granted_mode: 0,
        }),
        lease_fence: (features & FEAT_BURST_FENCED_WRITES != 0
            && matches!(typ, TWRITE | TSTREAM))
            .then_some(super::tlv::LeaseFence::default()),
        operation_id: (features & FEAT_OPERATION_ID != 0
            && matches!(typ, TWRITE | TSTREAM))
            .then_some(&operation_id),
        stream_prio: (typ == RSTREAM).then_some(0),
        ..Default::default()
    };
    data_capacity_with(msize, typ, &exts)
}

/// Useful bytes remaining after the sealed envelope, padded TLVs and fixed fields.
pub(crate) fn data_capacity(msize: u32, typ: u8, volatile: bool) -> u32 {
    data_capacity_with_manifest(msize, typ, volatile, false)
}

// ---------------------------------------------------------------------------
// The opcode registry (WIRE-06, D-28; fcall.h and RFC section 6.1)
// ---------------------------------------------------------------------------

/// fcall.h `Tversion`: negotiate the dialect and message unit.
pub const TVERSION: u8 = 100;
/// fcall.h `Rversion`.
pub const RVERSION: u8 = 101;
/// fcall.h `Tauth`.
pub const TAUTH: u8 = 102;
/// fcall.h `Rauth`.
pub const RAUTH: u8 = 103;
/// fcall.h `Tattach`.
pub const TATTACH: u8 = 104;
/// fcall.h `Rattach`.
pub const RATTACH: u8 = 105;
/// fcall.h `Rerror`.  106 (`Terror`) is illegal and deliberately absent.
pub const RERROR: u8 = 107;
/// fcall.h `Tflush`.
pub const TFLUSH: u8 = 108;
/// fcall.h `Rflush`.
pub const RFLUSH: u8 = 109;
/// fcall.h `Twalk`.
pub const TWALK: u8 = 110;
/// fcall.h `Rwalk`.
pub const RWALK: u8 = 111;
/// fcall.h `Topen`.
pub const TOPEN: u8 = 112;
/// fcall.h `Ropen`.
pub const ROPEN: u8 = 113;
/// fcall.h `Tcreate`.
pub const TCREATE: u8 = 114;
/// fcall.h `Rcreate`.
pub const RCREATE: u8 = 115;
/// fcall.h `Tread`.
pub const TREAD: u8 = 116;
/// fcall.h `Rread`.
pub const RREAD: u8 = 117;
/// fcall.h `Twrite`.
pub const TWRITE: u8 = 118;
/// fcall.h `Rwrite`.
pub const RWRITE: u8 = 119;
/// fcall.h `Tclunk`.
pub const TCLUNK: u8 = 120;
/// fcall.h `Rclunk`.
pub const RCLUNK: u8 = 121;
/// fcall.h `Tremove`.
pub const TREMOVE: u8 = 122;
/// fcall.h `Rremove`.
pub const RREMOVE: u8 = 123;
/// fcall.h `Tstat`.
pub const TSTAT: u8 = 124;
/// fcall.h `Rstat`.
pub const RSTAT: u8 = 125;
/// fcall.h `Twstat`.
pub const TWSTAT: u8 = 126;
/// fcall.h `Rwstat`.
pub const RWSTAT: u8 = 127;

/// RFC section 6.1 `Tcompound`: an atomic multi-operation pipeline.
pub const TCOMPOUND: u8 = 130;
/// RFC section 6.1 `Rcompound`.
pub const RCOMPOUND: u8 = 131;
/// RFC section 6.1 `Tstream`.
pub const TSTREAM: u8 = 132;
/// RFC section 6.1 `Rstream`.
pub const RSTREAM: u8 = 133;
/// RFC section 6.1 `Tlease_revoke`.
pub const TLEASE_REVOKE: u8 = 134;
/// RFC section 6.1 `Rlease_ack`.
pub const RLEASE_ACK: u8 = 135;
/// RFC section 6.1 `Treclaim`.
pub const TRECLAIM: u8 = 136;
/// RFC section 6.1 `Rreclaim`.
pub const RRECLAIM: u8 = 137;
/// P3 `Trekey`: the in-band re-key request.
pub const TREKEY: u8 = 138;
/// P3 `Rrekey`: the in-band re-key answer.
pub const RREKEY: u8 = 139;
/// Locked P3 RAS callback request opcode.
pub const TFAULT_EVENT: u8 = 140;
/// Locked P3 RAS callback acknowledgement opcode.
pub const RFAULT_ACK: u8 = 141;
/// Locked P1 standalone BulkPage transport acknowledgement request.
pub const TACK: u8 = 142;
/// Locked P1 standalone BulkPage transport acknowledgement reply.
pub const RACK: u8 = 143;
/// Locked P5A durable-sync request opcode.
pub const TSYNC: u8 = 144;
/// Locked P5A durable-sync reply opcode.
pub const RSYNC: u8 = 145;

/// The canonical name of a registry opcode, or `None` when the value is not
/// in the dialect's registry (WIRE-06, D-28).
///
/// `Terror` (106) is illegal and absent; 128 and 129 are the gap before the
/// new pair set; every value above 139 is unknown.
pub fn opcode_name(typ: u8) -> Option<&'static str> {
    Some(match typ {
        TVERSION => "Tversion",
        RVERSION => "Rversion",
        TAUTH => "Tauth",
        RAUTH => "Rauth",
        TATTACH => "Tattach",
        RATTACH => "Rattach",
        RERROR => "Rerror",
        TFLUSH => "Tflush",
        RFLUSH => "Rflush",
        TWALK => "Twalk",
        RWALK => "Rwalk",
        TOPEN => "Topen",
        ROPEN => "Ropen",
        TCREATE => "Tcreate",
        RCREATE => "Rcreate",
        TREAD => "Tread",
        RREAD => "Rread",
        TWRITE => "Twrite",
        RWRITE => "Rwrite",
        TCLUNK => "Tclunk",
        RCLUNK => "Rclunk",
        TREMOVE => "Tremove",
        RREMOVE => "Rremove",
        TSTAT => "Tstat",
        RSTAT => "Rstat",
        TWSTAT => "Twstat",
        RWSTAT => "Rwstat",
        TCOMPOUND => "Tcompound",
        RCOMPOUND => "Rcompound",
        TSTREAM => "Tstream",
        RSTREAM => "Rstream",
        TLEASE_REVOKE => "Tlease_revoke",
        RLEASE_ACK => "Rlease_ack",
        TRECLAIM => "Treclaim",
        RRECLAIM => "Rreclaim",
        TREKEY => "Trekey",
        RREKEY => "Rrekey",
        TFAULT_EVENT => "Tfault_event",
        RFAULT_ACK => "Rfault_ack",
        TACK => "Tack",
        RACK => "Rack",
        TSYNC => "Tsync",
        RSYNC => "Rsync",
        _ => return None,
    })
}

/// Whether `typ` names a T-message: a known, even opcode.
pub fn is_t_message(typ: u8) -> bool {
    opcode_name(typ).is_some() && typ.is_multiple_of(2)
}

// ---------------------------------------------------------------------------
// Unverified and Verified (WIRE-03, T-04-12)
// ---------------------------------------------------------------------------

/// A packet whose `Size` has been bounded but whose MAC has not checked.
///
/// Only [`Unverified::len`] is readable, so no decode can run on
/// unauthenticated bytes (WIRE-03).
pub struct Unverified<'a> {
    packet: &'a mut [u8],
}

#[allow(clippy::len_without_is_empty)] // the plan's only accessor is `len`
impl<'a> Unverified<'a> {
    /// Bound `packet` by its claimed `Size` (T-04-11).
    ///
    /// `frame_size` applies both bounds — at least [`MIN_PACKET_LEN`] and at
    /// most the negotiated msize — before any body byte is read, and the
    /// slice length must equal the claimed `Size`.
    pub fn new(packet: &'a mut [u8], msize: u32) -> crate::Result<Unverified<'a>> {
        if packet.len() < 4 {
            return Err("chan: runt packet");
        }
        let prefix: [u8; 4] = packet[..4].try_into().expect("the Size slice is 4 bytes");
        let size = frame_size(&prefix, msize)?;
        if size != packet.len() {
            return Err("chan: packet length disagrees with its size field");
        }
        Ok(Unverified { packet })
    }

    /// The whole packet length, already bounded against `msize`.
    pub fn len(&self) -> usize {
        self.packet.len()
    }

    /// Take the bounded bytes so `chan::transport` can verify the MAC and
    /// decrypt in place (crate-private).
    ///
    /// The public API exposes only the bounded length.
    pub(crate) fn take(self) -> &'a mut [u8] {
        self.packet
    }

    /// Borrow the bounded bytes without consuming them (crate-private peek
    /// for authentication of duplicate datagrams).
    pub(crate) fn as_slice(&self) -> &[u8] {
        self.packet
    }
}

/// An authenticated packet. The body remains ciphertext when the caller
/// defers decryption.
pub struct Verified<'a> {
    header: Header,
    deferred_bulk: bool,
    tlvs: &'a [u8],
    body: alloc::borrow::Cow<'a, [u8]>,
}

impl<'a> Verified<'a> {
    /// The only constructor: crate-private, called by `chan::transport` after
    /// the packet MAC verifies.
    ///
    /// The header's `ext_len` splits the cleartext TLV area from the
    /// body, skipping the Header MAC. Both slices are bounds-checked against a
    /// packet whose length the transport already validated.
    pub(crate) fn new_verified(
        header: Header, packet: &'a [u8], deferred_bulk: bool, expanded: Option<alloc::vec::Vec<u8>>,
    ) -> crate::Result<Verified<'a>> {
        let size = header.size as usize;
        if size < HEADER_LEN + HEADER_MAC_LEN {
            return Err("chan: verified packet length below the header MAC");
        }
        let tlv_end = HEADER_LEN
            .checked_add(header.ext_len as usize)
            .ok_or("chan: TLV area length overflows usize")?;
        let body_start = tlv_end
            .checked_add(HEADER_MAC_LEN)
            .ok_or("chan: body offset overflows usize")?;
        let has_payload = (header.flags & FrameFlags::HAS_PAYLOAD) != 0;
        let body_end = if has_payload {
            size.checked_sub(PAYLOAD_MAC_LEN).ok_or("chan: payload frame below its MAC")?
        } else {
            body_start
        };
        let Some(tlvs) = packet.get(HEADER_LEN..tlv_end) else {
            return Err("chan: TLV area runs past the packet");
        };
        let Some(body) = packet.get(body_start..body_end) else {
            return Err("chan: body runs past the packet");
        };
        let body = match expanded {
            Some(bytes) => alloc::borrow::Cow::Owned(bytes),
            None => alloc::borrow::Cow::Borrowed(body),
        };
        Ok(Verified { header, tlvs, body, deferred_bulk })
    }

    /// Only authenticated BulkPage ciphertext can back a lazy fault.
    pub(crate) fn deferred_bulk(&self) -> bool {
        self.deferred_bulk
    }

    /// The verified header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The cleartext, authenticated TLV area.
    pub fn tlvs(&self) -> &'a [u8] {
        self.tlvs
    }

    /// Logical body for inline opens; deferred bodies remain sealed and borrowed.
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

/// Check structural rules, including room for the TLVs and required MACs,
/// against the legacy (zero-feature) policy.  Tack/Rack are feature-gated and
/// therefore refused here; use [`check_header_with_features`] with the
/// negotiated mask on a feature-aware session.
pub fn check_header(header: &Header, packet_len: usize) -> crate::Result<()> {
    check_header_with_features(header, packet_len, 0)
}

/// Check structural rules with the negotiated feature mask.
///
/// This check neither verifies the MACs nor parses extension values.  Tack
/// and Rack are accepted only when `FEAT_SACK_NACK` was negotiated, and must
/// carry an empty body, `HAS_PAYLOAD = 0`, an all-zero FidHandle, `NOTAG` and
/// exactly one `EXT_SACK_NACK` record.
pub fn check_header_with_features(
    header: &Header,
    packet_len: usize,
    features: FeatureMask,
) -> crate::Result<()> {
    FrameFlags::validate(header.flags)?;
    if opcode_name(header.typ).is_none() {
        return Err("chan: unknown opcode");
    }
    if matches!(header.typ, TSYNC | RSYNC) {
        if features & FEAT_BURST_FENCED_WRITES == 0 {
            return Err("chan: Tsync/Rsync requires negotiated FEAT_BURST_FENCED_WRITES");
        }
        if !super::is_client_tag(header.tag) {
            return Err("chan: Tsync/Rsync requires an ordinary client request tag");
        }
    }
    if header.ext_mask & EXT_LEASE_FENCE != 0 && features & FEAT_BURST_FENCED_WRITES == 0 {
        return Err("chan: EXT_LEASE_FENCE requires negotiated FEAT_BURST_FENCED_WRITES");
    }
    let ack_opcode = matches!(header.typ, TACK | RACK);
    if ack_opcode {
        if features & FEAT_SACK_NACK == 0 {
            return Err("chan: Tack/Rack requires negotiated FEAT_SACK_NACK");
        }
        if header.tag != NOTAG {
            return Err("chan: Tack/Rack requires NOTAG");
        }
        if header.fid_handle != [0u8; 8] {
            return Err("chan: Tack/Rack requires an all-zero FidHandle");
        }
        if FrameFlags::has_payload(header.flags) {
            return Err("chan: Tack/Rack has no payload");
        }
        if header.ext_mask != EXT_SACK_NACK
            || header.ext_len as usize != super::tlv::RECORD_SACK_NACK
        {
            return Err("chan: Tack/Rack requires exactly EXT_SACK_NACK");
        }
    }
    if header.tag == 0 {
        return Err("chan: tag 0 is not a valid correlation identifier");
    }
    if header.tag == NOTAG
        && !matches!(
            header.typ,
            TVERSION
                | RVERSION
                | TAUTH
                | RAUTH
                | TREAD
                | RREAD
                | TWRITE
                | RWRITE
                | TREKEY
                | RREKEY
                | TSTREAM
                | RSTREAM
                | TCOMPOUND
                | RCOMPOUND
        )
        && !(ack_opcode && features & FEAT_SACK_NACK != 0)
    {
        return Err("chan: NOTAG on an opcode outside version/re-key exchange space");
    }
    if matches!(header.typ, TFAULT_EVENT | RFAULT_ACK) {
        if !super::is_server_callback_tag(header.tag) {
            return Err("chan: RAS callback tag outside the server callback range");
        }
        if header.fid_handle != [0u8; 8] {
            return Err("chan: RAS callback requires an all-zero FidHandle");
        }
    }
    // The mandatory zone fails closed on an unknown bit; the advisory zone may
    // carry records this receiver does not know (RFC §4.5).
    if header.ext_mask & EXT_MANDATORY_MASK & !EXT_KNOWN != 0 {
        return Err("chan: ExtMask unknown mandatory bit");
    }
    let ext_len = header.ext_len as usize;
    if header.ext_mask == 0 && ext_len != 0 {
        return Err("chan: nonzero TLV area length with a zero ExtMask");
    }
    if header.ext_mask != 0 && ext_len == 0 {
        return Err("chan: zero TLV area length with a nonzero ExtMask");
    }
    if !ext_len.is_multiple_of(8) {
        return Err("chan: TLV area length is not a multiple of 8");
    }
    let has_payload = FrameFlags::has_payload(header.flags);
    let min_len = HEADER_LEN
        + ext_len
        + HEADER_MAC_LEN
        + if has_payload { PAYLOAD_MAC_LEN } else { 0 };
    if packet_len < min_len {
        return Err("chan: packet below its structural length");
    }
    if has_payload != (packet_len > min_len) {
        return Err("chan: HAS_PAYLOAD disagrees with body length");
    }
    // D-12: the capability bit is the discriminator between the two handle
    // kinds, and a stateful handle is never all zero because its generation
    // is never zero.
    if header.ext_mask & EXT_STATELESS_CAP != 0 && header.fid_handle != [0u8; 8] {
        return Err("chan: capability bit with a nonzero header handle");
    }
    if header.ext_mask & EXT_PAGE_MANIFEST != 0 {
        if features & FEAT_PAGE_MANIFEST == 0 {
            return Err("chan: EXT_PAGE_MANIFEST requires negotiated FEAT_PAGE_MANIFEST");
        }
        if !matches!(header.typ, RREAD | RSTREAM) {
            return Err("chan: EXT_PAGE_MANIFEST only rides Rread/Rstream");
        }
    }
    if header.ext_mask & EXT_RESUME_SELECTOR != 0
        && !matches!(header.typ, TATTACH | RATTACH)
    {
        return Err("chan: EXT_RESUME_SELECTOR only rides Tattach/Rattach");
    }
    if header.ext_mask & EXT_OPERATION_ID != 0 {
        if features & FEAT_OPERATION_ID == 0 {
            return Err("operation id unsupported");
        }
        if matches!(
            header.typ,
            RVERSION
                | RAUTH
                | RATTACH
                | RERROR
                | RFLUSH
                | RWALK
                | ROPEN
                | RCREATE
                | RREAD
                | RWRITE
                | RCLUNK
                | RREMOVE
                | RSTAT
                | RWSTAT
                | RCOMPOUND
                | RSTREAM
                | RLEASE_ACK
                | RRECLAIM
                | RREKEY
                | RFAULT_ACK
                | RACK
                | RSYNC
        ) {
            return Err("operation id invalid");
        }
    }
    Ok(())
}

/// The authenticated flags at byte 7 (RFC §4.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    /// Nonvolatile data follows the prefix, in chunks up to 4 KiB. No lane
    /// or physical/file alignment is implied.
    pub const PAGE_ALIGNED: u8 = 1 << 0;
    /// The frame carries a non-empty ciphertext body and a Payload MAC.
    pub const HAS_PAYLOAD: u8 = 1 << 1;
    /// The caller mounted with `MNT_MESH_SOFT` semantics.
    pub const SOFT_MOUNT: u8 = 1 << 2;
    /// The frame is sealed in-band re-key traffic.
    pub const REKEY_EXCHANGE: u8 = 1 << 3;
    /// Every bit this dialect knows.
    pub const KNOWN: u8 = Self::PAGE_ALIGNED | Self::HAS_PAYLOAD | Self::SOFT_MOUNT | Self::REKEY_EXCHANGE;

    /// Validate the flag byte: unknown bits and PAGE_ALIGNED without a payload
    /// are refused (RFC §4.3).
    pub fn validate(flags: u8) -> crate::Result<()> {
        if flags & !(Self::PAGE_ALIGNED | Self::HAS_PAYLOAD | Self::SOFT_MOUNT | Self::REKEY_EXCHANGE)
            != 0
        {
            return Err("chan: unknown FrameFlags bit");
        }
        if flags & Self::PAGE_ALIGNED != 0 && flags & Self::HAS_PAYLOAD == 0 {
            return Err("chan: PAGE_ALIGNED without HAS_PAYLOAD");
        }
        Ok(())
    }

    /// Whether the flags carry a payload.
    pub const fn has_payload(flags: u8) -> bool {
        flags & Self::HAS_PAYLOAD != 0
    }

    /// Whether the payload is eligible for page-chunk staging.
    pub const fn is_page_aligned(flags: u8) -> bool {
        flags & Self::PAGE_ALIGNED != 0
    }
}

/// The optional 40-byte mesh overlay routing shim (RFC §4.1).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshRouteHeader {
    /// `BLAKE3_128("r9 mesh node id" || pub_dst)`.
    pub dst_node: [u8; 16],
    /// `BLAKE3_128("r9 mesh node id" || pub_src)`.
    pub src_node: [u8; 16],
    /// The enclosed frame's byte length.
    pub payload_len_le: [u8; 4],
    /// A route / key-generation hint.
    pub path_epoch_le: [u8; 2],
    /// The lane: 0 Control, 1 Metadata, 2 BulkPage.
    pub lane: u8,
    /// Decremented per hop; a zero hop limit is dropped.
    pub hop_limit: u8,
}

impl MeshRouteHeader {
    /// The 40-byte wire form.
    pub fn to_bytes(&self) -> [u8; MESH_ROUTE_HDR_LEN] {
        let mut out = [0u8; MESH_ROUTE_HDR_LEN];
        out[0..16].copy_from_slice(&self.dst_node);
        out[16..32].copy_from_slice(&self.src_node);
        out[32..36].copy_from_slice(&self.payload_len_le);
        out[36..38].copy_from_slice(&self.path_epoch_le);
        out[38] = self.lane;
        out[39] = self.hop_limit;
        out
    }

    /// Decode the 40-byte wire form; an unknown lane or zero hop limit is
    /// refused (RFC §4.1).
    pub fn from_bytes(buf: &[u8]) -> crate::Result<MeshRouteHeader> {
        if buf.len() < MESH_ROUTE_HDR_LEN {
            return Err("chan: truncated MeshRouteHeader");
        }
        if crypto::lane::MeshLane::from_u8(buf[38]).is_none() {
            return Err("chan: MeshRouteHeader lane outside 0..=2");
        }
        if buf[39] == 0 {
            return Err("chan: MeshRouteHeader hop limit 0");
        }
        let mut dst_node = [0u8; 16];
        let mut src_node = [0u8; 16];
        let mut payload_len_le = [0u8; 4];
        let mut path_epoch_le = [0u8; 2];
        dst_node.copy_from_slice(&buf[0..16]);
        src_node.copy_from_slice(&buf[16..32]);
        payload_len_le.copy_from_slice(&buf[32..36]);
        path_epoch_le.copy_from_slice(&buf[36..38]);
        Ok(MeshRouteHeader {
            dst_node,
            src_node,
            payload_len_le,
            path_epoch_le,
            lane: buf[38],
            hop_limit: buf[39],
        })
    }
}
