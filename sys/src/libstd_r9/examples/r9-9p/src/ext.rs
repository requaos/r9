//! Cleartext framing for the local `9P2000.aead-local` dialect: the
//! 9P2000.aead 28-byte header and TLV area without MACs or encryption.

use crate::fcall::{Msg, Type, EXT_HEADER_LEN};
use crate::tlv::{self, Exts};

pub const HAS_PAYLOAD: u8 = 1 << 1;
const KNOWN_FLAGS: u8 = 0x0F;

/// One decoded extended frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtFrame<'a> {
    pub typ: u8,
    pub tag: u16,
    pub flags: u8,
    pub fid_handle: [u8; 8],
    pub seq: u64,
    pub ext_mask: u16,
    pub ext_len: u16,
    pub exts: Exts,
    pub body: &'a [u8],
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8"))
}

/// Decode one complete local extended frame.
pub fn decode_ext_frame(frame: &[u8]) -> Option<ExtFrame<'_>> {
    if frame.len() < EXT_HEADER_LEN {
        return None;
    }
    let size = u32_at(frame, 0) as usize;
    if size != frame.len() {
        return None;
    }
    let typ = frame[4];
    Type::from_u8(typ)?;
    let tag = u16_at(frame, 5);
    if tag == 0 {
        return None;
    }
    let flags = frame[7];
    if flags & !KNOWN_FLAGS != 0 {
        return None;
    }
    let mut fid_handle = [0u8; 8];
    fid_handle.copy_from_slice(&frame[8..16]);
    let seq = u64_at(frame, 16);
    let ext_mask = u16_at(frame, 24);
    let ext_len = u16_at(frame, 26) as usize;
    if ext_mask == 0 && ext_len != 0 {
        return None;
    }
    if ext_mask != 0 && ext_len == 0 {
        return None;
    }
    if ext_len % 8 != 0 {
        return None;
    }
    let tlv_end = EXT_HEADER_LEN.checked_add(ext_len)?;
    let area = frame.get(EXT_HEADER_LEN..tlv_end)?;
    let exts = tlv::parse(ext_mask, area).ok()?;
    let body = frame.get(tlv_end..)?;
    let has_payload = flags & HAS_PAYLOAD != 0;
    if has_payload != !body.is_empty() {
        return None;
    }
    if flags & 0x01 != 0 && !has_payload {
        return None;
    }
    Some(ExtFrame { typ, tag, flags, fid_handle, seq, ext_mask, ext_len: ext_len as u16, exts, body })
}

/// Encode one local extended frame.
pub fn encode_ext_frame(
    typ: u8,
    tag: u16,
    fid_handle: [u8; 8],
    flags: u8,
    seq: u64,
    exts: &Exts,
    body: &[u8],
) -> Option<Vec<u8>> {
    if Type::from_u8(typ).is_none() || tag == 0 {
        return None;
    }
    let mut tlvs = Vec::new();
    tlv::encode(exts, &mut tlvs);
    if tlvs.len() % 8 != 0 || tlvs.len() > u16::MAX as usize {
        return None;
    }
    let total = EXT_HEADER_LEN.checked_add(tlvs.len())?.checked_add(body.len())?;
    let size = u32::try_from(total).ok()?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&size.to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    let mut flags = flags;
    if body.is_empty() {
        flags &= !HAS_PAYLOAD;
    } else {
        flags |= HAS_PAYLOAD;
    }
    out.push(flags);
    out.extend_from_slice(&fid_handle);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&exts.mask().to_le_bytes());
    out.extend_from_slice(&(tlvs.len() as u16).to_le_bytes());
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(body);
    Some(out)
}

/// Encode a message in the local extended envelope.
pub fn encode_ext_msg(msg: &Msg, exts: &Exts) -> Option<Vec<u8>> {
    let body = msg.encode_body_vec()?;
    let handle = match msg {
        Msg::Tstream { fid_handle, .. } => *fid_handle,
        _ => [0u8; 8],
    };
    encode_ext_frame(msg.kind().number(), msg.tag(), handle, 0, 0, exts, &body)
}

/// Decode a message inside one local extended frame.
pub fn decode_ext_msg(frame: &[u8]) -> Option<(Msg, ExtFrame<'_>)> {
    let ext = decode_ext_frame(frame)?;
    let msg = Msg::decode_body(ext.typ, ext.tag, ext.body)?;
    Some((msg, ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fcall::{Msg, VERSION_EXTENDED};
    use crate::tlv::{Exts, QidVolatility};

    #[test]
    fn extended_frame_round_trip_carries_tlvs_and_body() {
        let exts = Exts {
            deadline: Some(5_000_000),
            qid_volatility: Some(QidVolatility { class: 0x40, lease_gen: 3, granted_mode: 1 }),
            ..Exts::default()
        };
        let msg = Msg::Ropen {
            tag: 7,
            qid: crate::fcall::Qid::new(0, 0, 42),
            iounit: 4096,
        };
        let frame = encode_ext_msg(&msg, &exts).unwrap();
        assert_eq!(u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize, frame.len());
        assert_eq!(frame[4], 113);
        assert_eq!(u16::from_le_bytes([frame[5], frame[6]]), 7);
        assert_eq!(frame[7], 0x02);
        let (back, ext) = decode_ext_msg(&frame).unwrap();
        assert_eq!(back, msg);
        assert_eq!(ext.exts, exts);
        assert_eq!(ext.ext_len, exts.encoded_len() as u16);
        assert_eq!(VERSION_EXTENDED, b"9P2000.aead-local");
    }
}
