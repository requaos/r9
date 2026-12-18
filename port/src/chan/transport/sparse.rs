//! WC-5/6: explicit sparse and optional compressed stream layouts.

use super::{
    Direction, Exts, Header, LaneKeys, Layout, PAGE_BLOCKS, PAGE_LEN, msg, packet_len, tlv, wire,
};
use alloc::vec::Vec;
use ds::bulk::{MAX_LOGICAL, lz4};

const _: () = assert!(PAGE_LEN == ds::bulk::PAGE);

pub(super) fn stream_opcode(direction: Direction) -> u8 {
    match direction {
        Direction::ClientToServer => wire::TSTREAM,
        Direction::ServerToClient => wire::RSTREAM,
    }
}

fn valid_params(typ: u8, params: &[u8], logical: usize) -> bool {
    let count = match typ {
        wire::TSTREAM
            if params.len() == 28
                && params[24..26] == msg::STREAM_DATA.to_le_bytes()
                && params[26..] == [0; 2] =>
        {
            let offset = u64::from_le_bytes(params[12..20].try_into().expect("stream offset"));
            if offset.checked_add(logical as u64).is_none() {
                return false;
            }
            &params[20..24]
        }
        wire::RSTREAM if params.len() == 16 => &params[12..16],
        _ => return false,
    };
    count == (logical as u32).to_le_bytes()
}

pub(super) enum Mode {
    Off,
    Sparse,
    Lz4(lz4::Scratch),
}

impl Mode {
    // Run before the send lock. Encoding is optional: allocation failure falls back to raw.
    pub(super) fn pack(&mut self, typ: u8, body: &[u8]) -> Option<(Layout, Vec<u8>)> {
        let (params, data) = body.split_at_checked(msg::prefix_len(typ)?)?;
        if !(PAGE_LEN..=MAX_LOGICAL).contains(&data.len()) || !valid_params(typ, params, data.len())
        {
            return None;
        }
        match self {
            Self::Off => None,
            Self::Sparse => {
                let layout = Layout::sparse(data)?;
                Some((layout, layout.pack_sparse(data).ok()?))
            }
            Self::Lz4(scratch) => scratch.pack(data).ok()?,
        }
    }
}

pub(super) fn valid_header(
    h: &Header,
    len: usize,
    exts: &Exts<'_>,
    layout: Layout,
    msize: u32,
) -> bool {
    let Some(prefix) = msg::prefix_len(h.typ) else { return false };
    let Some(base) = usize::from(h.ext_len).checked_sub(tlv::record_len(layout.value_len())) else {
        return false;
    };
    len == prefix + layout.stored_len()
        && wire::FrameFlags::is_page_aligned(h.flags)
        && msg::layout_matches(h, prefix + layout.logical_len(), exts)
        && packet_len(base, prefix + layout.logical_len(), msize).is_ok()
}

// Each chunk keeps its logical counter even after omitted or compressed chunks.
pub(super) fn crypt(
    keys: &LaneKeys,
    seq: u64,
    layout: Layout,
    wire: &mut [u8],
) -> crate::Result<()> {
    let (params, mut tail) = wire.split_at_mut(wire.len() - layout.stored_len());
    keys.keystream(seq, 0, params).map_err(|_| "chan: bulk prefix keystream failed")?;
    for (i, &n) in layout.lengths().iter().enumerate() {
        if n == 0 {
            continue;
        }
        let (block, rest) = tail.split_at_mut(usize::from(n));
        keys.keystream(seq, 1 + (i * PAGE_BLOCKS) as u32, block)
            .map_err(|_| "chan: bulk block keystream failed")?;
        tail = rest;
    }
    Ok(())
}

pub(super) fn open(
    keys: &LaneKeys,
    h: &Header,
    layout: Layout,
    wire: &mut [u8],
) -> crate::Result<Vec<u8>> {
    crypt(keys, h.seq, layout, wire)?;
    let (params, tail) = wire.split_at(wire.len() - layout.stored_len());
    if !valid_params(h.typ, params, layout.logical_len()) {
        return Err("chan: stream parameters disagree with layout");
    }
    let mut body = if layout.flags() == ds::bulk::ZERO {
        layout.expand_sparse(tail)
    } else {
        lz4::expand(&layout, tail)
    }
    .map_err(|_| "chan: invalid bulk data")?;
    body.try_reserve_exact(params.len()).map_err(|_| "chan: bulk body allocation failed")?;
    body.resize(params.len() + layout.logical_len(), 0);
    body.copy_within(..layout.logical_len(), params.len());
    body[..params.len()].copy_from_slice(params);
    Ok(body)
}
