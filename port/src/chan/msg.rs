//! msg — the base 9P2000 message body codecs (WIRE-06, D-28, P4).
//!
//! The base bodies use the 9P2000 `convS2M` layout, so
//! the `fid[4]` in a body is the client-scoped fid number; the server-issued
//! handle travels in the envelope header (P4).  Every multi-byte field is
//! little-endian.  Strings are a 16-bit little-endian byte length followed by
//! raw bytes, with no UTF-8 validation or normalization (as in `devmnt`).
//!
//! The decoder uses a private checked cursor and requires exact consumption;
//! every error is a static `"chan: ..."` string and no wire length is trusted
//! (T-04-14).
//!
//! This module handles body layout, leaving dispatch to the endpoints.
//! `Rread`, `Twrite`, `Tstream` and `Rstream` carry a parameter block
//! followed by exactly the useful data. A read request has no data tail.
//! Parameters encrypt from ChaCha20 block counter 0 and data chunk
//! `i` from `1 + 64 * i` (P5); every parameter block fits one 64-byte block.

use alloc::vec::Vec;

use crate::dat::Qid;

use super::{PAGE_LEN, wire};

/// The 9P2000 maximum number of path elements in a `Twalk` / `Rwalk`
/// (`fcall.h` `MAXWELEM`).
pub const MAXWELEM: usize = 16;

/// The largest parameter block of a D-09 data body: one ChaCha20 block (P5).
pub const MAX_PARAMS_LEN: usize = 64;

/// Re-key request kind (P3).
pub const REKEY_REQUEST: u8 = 0;
/// Re-key cutover marker kind (P3).
pub const REKEY_MARKER: u8 = 1;
/// Re-key acknowledgement kind (P3).
pub const REKEY_ACK: u8 = 2;
/// Re-key cancellation kind (P1.9): candidate `generation_le = g+1`, zero confirm.
pub const REKEY_CANCEL: u8 = 3;

/// `Tstream`/`Rstream` stream flags (RFC §6.3.2).
pub const STREAM_OPEN_READ: u16 = 0x01;
pub const STREAM_OPEN_WRITE: u16 = 0x02;
pub const STREAM_DATA: u16 = 0x04;
pub const STREAM_CREDIT: u16 = 0x08;
pub const STREAM_FIN: u16 = 0x10;

/// One 9P message body, in the `fcall.h` field order.
///
/// Qids use [`crate::dat::Qid`].
#[derive(Clone, Debug)]
pub enum Msg {
    // ---- base 9P2000 set, 100 to 127 (D-28) ------------------------------
    Tversion {
        msize: u32,
        version: Vec<u8>,
        feature_mask: Option<u32>,
    },
    Rversion {
        msize: u32,
        version: Vec<u8>,
        epoch: Option<u16>,
        feature_mask: Option<u32>,
    },
    Tauth {
        afid: u32,
        uname: Vec<u8>,
        aname: Vec<u8>,
    },
    Rauth {
        aqid: Qid,
    },
    Tattach {
        fid: u32,
        afid: u32,
        uname: Vec<u8>,
        aname: Vec<u8>,
    },
    Rattach {
        qid: Qid,
    },
    Rerror {
        ename: Vec<u8>,
    },
    Tflush {
        oldtag: u16,
    },
    Rflush,
    Twalk {
        fid: u32,
        newfid: u32,
        wname: Vec<Vec<u8>>,
    },
    Rwalk {
        wqid: Vec<Qid>,
    },
    Topen {
        fid: u32,
        mode: u8,
    },
    Ropen {
        qid: Qid,
        iounit: u32,
    },
    Tcreate {
        fid: u32,
        name: Vec<u8>,
        perm: u32,
        mode: u8,
    },
    Rcreate {
        qid: Qid,
        iounit: u32,
    },
    Tread {
        fid: u32,
        offset: u64,
        count: u32,
    },
    Rread {
        data: Vec<u8>,
    },
    Twrite {
        fid: u32,
        offset: u64,
        data: Vec<u8>,
    },
    Rwrite {
        count: u32,
    },
    Tclunk {
        fid: u32,
    },
    Rclunk,
    Tremove {
        fid: u32,
    },
    Rremove,
    Tstat {
        fid: u32,
    },
    Rstat {
        stat: Vec<u8>,
    },
    Twstat {
        fid: u32,
        stat: Vec<u8>,
    },
    Rwstat,

    // ---- new pairs 130 to 139 (WIRE-06; RFC section 6.2, P3) -------------
    //
    // The leading `size[4] type tag[2]` is
    // the envelope's; a `fid_handle[8]` field stays in the body as written.
    Tcompound {
        num_ops: u16,
        op_stream: Vec<u8>,
    },
    Rcompound {
        num_completed: u16,
        status: u16,
        result_stream: Vec<u8>,
    },
    Tstream {
        fid_handle: [u8; 8],
        stream_id: u32,
        flags: u16,
        offset: u64,
        count: u32,
        data: Vec<u8>,
    },
    Rstream {
        stream_id: u32,
        chunk_seq: u64,
        data: Vec<u8>,
    },
    TleaseRevoke {
        qid_path: u64,
        lease_gen: u64,
        target_mode: u8,
        num_blocks: u32,
        block_ranges: Vec<u8>,
    },
    RleaseAck {
        qid_path: u64,
        lease_gen: u64,
        client_status: u8,
    },
    Treclaim {
        old_handle: [u8; 8],
        target_epoch: u16,
        client_token: [u8; 32],
    },
    Rreclaim {
        new_handle: [u8; 8],
        recovery_status: u16,
    },
    Trekey {
        kind: u8,
        generation: u32,
        confirm: [u8; 32],
    },
    Rrekey {
        kind: u8,
        generation: u32,
        confirm: [u8; 32],
    },

    // ---- P3 RAS callbacks (opcodes 140/141; spec §6) ---------------------
    /// Server-initiated `Tfault_event` callback (60-byte body).
    TfaultEvent {
        event: crate::ras::RasEvent,
    },
    /// Client `Rfault_ack` callback acknowledgement (9-byte body).
    RfaultAck {
        ack: crate::ras::RasAck,
    },
    /// P1 standalone BulkPage transport acknowledgement request (empty body).
    Tack,
    /// P1 standalone BulkPage transport acknowledgement reply (empty body).
    Rack,
    /// P5A whole-FID durable sync request (`lease_generation_le[8]`).
    Tsync {
        lease_generation: u64,
    },
    /// P5A durable sync reply (empty body; means Durable Commit).
    Rsync,
}

impl PartialEq for Msg {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Msg::Tversion {
                    msize: am,
                    version: av,
                    feature_mask: af,
                },
                Msg::Tversion {
                    msize: bm,
                    version: bv,
                    feature_mask: bf,
                },
            ) => am == bm && av == bv && af == bf,
            (
                Msg::Rversion {
                    msize: am,
                    version: av,
                    epoch: ae,
                    feature_mask: af,
                },
                Msg::Rversion {
                    msize: bm,
                    version: bv,
                    epoch: be,
                    feature_mask: bf,
                },
            ) => am == bm && av == bv && ae == be && af == bf,
            (
                Msg::Tauth {
                    afid: aa,
                    uname: au,
                    aname: an,
                },
                Msg::Tauth {
                    afid: ba,
                    uname: bu,
                    aname: bn,
                },
            ) => aa == ba && au == bu && an == bn,
            (Msg::Rauth { aqid: a }, Msg::Rauth { aqid: b }) => qid_eq(a, b),
            (
                Msg::Tattach {
                    fid: af,
                    afid: aa,
                    uname: au,
                    aname: an,
                },
                Msg::Tattach {
                    fid: bf,
                    afid: ba,
                    uname: bu,
                    aname: bn,
                },
            ) => af == bf && aa == ba && au == bu && an == bn,
            (Msg::Rattach { qid: a }, Msg::Rattach { qid: b }) => qid_eq(a, b),
            (Msg::Rerror { ename: a }, Msg::Rerror { ename: b }) => a == b,
            (Msg::Tflush { oldtag: a }, Msg::Tflush { oldtag: b }) => a == b,
            (Msg::Rflush, Msg::Rflush) => true,
            (
                Msg::Twalk {
                    fid: af,
                    newfid: an,
                    wname: aw,
                },
                Msg::Twalk {
                    fid: bf,
                    newfid: bn,
                    wname: bw,
                },
            ) => af == bf && an == bn && aw == bw,
            (Msg::Rwalk { wqid: a }, Msg::Rwalk { wqid: b }) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| qid_eq(x, y))
            }
            (
                Msg::Topen { fid: af, mode: am },
                Msg::Topen { fid: bf, mode: bm },
            ) => af == bf && am == bm,
            (
                Msg::Ropen {
                    qid: aq,
                    iounit: ai,
                },
                Msg::Ropen {
                    qid: bq,
                    iounit: bi,
                },
            ) => qid_eq(aq, bq) && ai == bi,
            (
                Msg::Tcreate {
                    fid: af,
                    name: an,
                    perm: ap,
                    mode: am,
                },
                Msg::Tcreate {
                    fid: bf,
                    name: bn,
                    perm: bp,
                    mode: bm,
                },
            ) => af == bf && an == bn && ap == bp && am == bm,
            (
                Msg::Rcreate {
                    qid: aq,
                    iounit: ai,
                },
                Msg::Rcreate {
                    qid: bq,
                    iounit: bi,
                },
            ) => qid_eq(aq, bq) && ai == bi,
            (
                Msg::Tread {
                    fid: af,
                    offset: ao,
                    count: ac,
                },
                Msg::Tread {
                    fid: bf,
                    offset: bo,
                    count: bc,
                },
            ) => af == bf && ao == bo && ac == bc,
            (Msg::Rread { data: a }, Msg::Rread { data: b }) => a == b,
            (
                Msg::Twrite {
                    fid: af,
                    offset: ao,
                    data: ad,
                },
                Msg::Twrite {
                    fid: bf,
                    offset: bo,
                    data: bd,
                },
            ) => af == bf && ao == bo && ad == bd,
            (Msg::Rwrite { count: a }, Msg::Rwrite { count: b }) => a == b,
            (Msg::Tclunk { fid: a }, Msg::Tclunk { fid: b }) => a == b,
            (Msg::Rclunk, Msg::Rclunk) => true,
            (Msg::Tremove { fid: a }, Msg::Tremove { fid: b }) => a == b,
            (Msg::Rremove, Msg::Rremove) => true,
            (Msg::Tstat { fid: a }, Msg::Tstat { fid: b }) => a == b,
            (Msg::Rstat { stat: a }, Msg::Rstat { stat: b }) => a == b,
            (
                Msg::Twstat { fid: af, stat: as_ },
                Msg::Twstat { fid: bf, stat: bs },
            ) => af == bf && as_ == bs,
            (Msg::Rwstat, Msg::Rwstat) => true,
            (
                Msg::Tcompound {
                    num_ops: an,
                    op_stream: ao,
                },
                Msg::Tcompound {
                    num_ops: bn,
                    op_stream: bo,
                },
            ) => an == bn && ao == bo,
            (
                Msg::Rcompound {
                    num_completed: ac,
                    status: as_,
                    result_stream: ar,
                },
                Msg::Rcompound {
                    num_completed: bc,
                    status: bs,
                    result_stream: br,
                },
            ) => ac == bc && as_ == bs && ar == br,
            (
                Msg::Tstream {
                    fid_handle: ah,
                    stream_id: ai,
                    flags: af,
                    offset: ao,
                    count: ac,
                    data: ad,
                },
                Msg::Tstream {
                    fid_handle: bh,
                    stream_id: bi,
                    flags: bf,
                    offset: bo,
                    count: bc,
                    data: bd,
                },
            ) => ah == bh && ai == bi && af == bf && ao == bo && ac == bc && ad == bd,
            (
                Msg::Rstream {
                    stream_id: ai,
                    chunk_seq: ac,
                    data: ad,
                },
                Msg::Rstream {
                    stream_id: bi,
                    chunk_seq: bc,
                    data: bd,
                },
            ) => ai == bi && ac == bc && ad == bd,
            (
                Msg::TleaseRevoke {
                    qid_path: aq,
                    lease_gen: ag,
                    target_mode: am,
                    num_blocks: an,
                    block_ranges: ar,
                },
                Msg::TleaseRevoke {
                    qid_path: bq,
                    lease_gen: bg,
                    target_mode: bm,
                    num_blocks: bn,
                    block_ranges: br,
                },
            ) => aq == bq && ag == bg && am == bm && an == bn && ar == br,
            (
                Msg::RleaseAck {
                    qid_path: aq,
                    lease_gen: ag,
                    client_status: ac,
                },
                Msg::RleaseAck {
                    qid_path: bq,
                    lease_gen: bg,
                    client_status: bc,
                },
            ) => aq == bq && ag == bg && ac == bc,
            (
                Msg::Treclaim {
                    old_handle: ah,
                    target_epoch: ae,
                    client_token: at,
                },
                Msg::Treclaim {
                    old_handle: bh,
                    target_epoch: be,
                    client_token: bt,
                },
            ) => ah == bh && ae == be && at == bt,
            (
                Msg::Rreclaim {
                    new_handle: ah,
                    recovery_status: ar,
                },
                Msg::Rreclaim {
                    new_handle: bh,
                    recovery_status: br,
                },
            ) => ah == bh && ar == br,
            (
                Msg::Trekey {
                    kind: ak,
                    generation: ag,
                    confirm: ac,
                },
                Msg::Trekey {
                    kind: bk,
                    generation: bg,
                    confirm: bc,
                },
            ) => ak == bk && ag == bg && ac == bc,
            (
                Msg::Rrekey {
                    kind: ak,
                    generation: ag,
                    confirm: ac,
                },
                Msg::Rrekey {
                    kind: bk,
                    generation: bg,
                    confirm: bc,
                },
            ) => ak == bk && ag == bg && ac == bc,
            (Msg::TfaultEvent { event: a }, Msg::TfaultEvent { event: b }) => a == b,
            (Msg::RfaultAck { ack: a }, Msg::RfaultAck { ack: b }) => a == b,
            (Msg::Tack, Msg::Tack) => true,
            (Msg::Rack, Msg::Rack) => true,
            (Msg::Tsync { lease_generation: a }, Msg::Tsync { lease_generation: b }) => a == b,
            (Msg::Rsync, Msg::Rsync) => true,
            _ => false,
        }
    }
}

impl Eq for Msg {}

/// `dat::Qid` does not derive `PartialEq`; compare its three fields.
fn qid_eq(a: &Qid, b: &Qid) -> bool {
    a.path == b.path && a.vers == b.vers && a.typ == b.typ
}

/// The parameter/data split of a D-09 data-message body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataLayout {
    /// The number of leading parameter bytes before the data.
    pub params_len: usize,
    /// Local pages required, including a possible short last chunk.
    pub pages: usize,
}

/// The parameter/data split of a data-message body, or `None` for a
/// non-data opcode (D-09, P5).
///
/// The transport uses this to place the keystream (parameters from block
/// counter 0, page `i` from `1 + 64 * i`).
pub fn data_layout(typ: u8, body: &[u8]) -> Option<DataLayout> {
    let params_len = prefix_len(typ)?;
    let data_len = body.len().saturating_sub(params_len);
    Some(DataLayout { params_len, pages: data_len.div_ceil(PAGE_LEN) })
}

pub(super) fn prefix_len(typ: u8) -> Option<usize> {
    Some(match typ {
        wire::TWRITE => 16,
        wire::TSTREAM => 28,
        wire::RREAD => 4,
        wire::RSTREAM => 16,
        _ => return None,
    })
}

/// Layout eligibility only: independent of lane, file offset and tail length.
pub fn page_aligned(typ: u8, body: &[u8], exts: &crate::chan::tlv::Exts<'_>) -> bool {
    eligible(typ, body.len(), exts)
}

/// Whether a response is a candidate for an `EXT_PAGE_MANIFEST` record:
/// a non-empty, page-aligned `Rread`/`Rstream` reply covering at most the
/// eight entries a single manifest can describe.
pub fn page_manifest_eligible(typ: u8, offset: u64, count: u32, data_len: usize) -> bool {
    matches!(typ, wire::RREAD | wire::RSTREAM)
        && offset.is_multiple_of(PAGE_LEN as u64)
        && data_len > 0
        && data_len <= count as usize
        && data_len.div_ceil(PAGE_LEN) <= 8
}

fn eligible(typ: u8, len: usize, exts: &crate::chan::tlv::Exts<'_>) -> bool {
    exts.qid_volatility.is_none_or(|value| value.class != 0x80)
        && prefix_len(typ).is_some_and(|prefix| prefix < len)
}

pub(super) fn layout_matches(
    header: &wire::Header, body_len: usize, exts: &crate::chan::tlv::Exts<'_>,
) -> bool {
    wire::FrameFlags::is_page_aligned(header.flags) == eligible(header.typ, body_len, exts)
}

/// The registry opcode for a message.
pub fn opcode(msg: &Msg) -> u8 {
    match msg {
        Msg::Tversion { .. } => wire::TVERSION,
        Msg::Rversion { .. } => wire::RVERSION,
        Msg::Tauth { .. } => wire::TAUTH,
        Msg::Rauth { .. } => wire::RAUTH,
        Msg::Tattach { .. } => wire::TATTACH,
        Msg::Rattach { .. } => wire::RATTACH,
        Msg::Rerror { .. } => wire::RERROR,
        Msg::Tflush { .. } => wire::TFLUSH,
        Msg::Rflush => wire::RFLUSH,
        Msg::Twalk { .. } => wire::TWALK,
        Msg::Rwalk { .. } => wire::RWALK,
        Msg::Topen { .. } => wire::TOPEN,
        Msg::Ropen { .. } => wire::ROPEN,
        Msg::Tcreate { .. } => wire::TCREATE,
        Msg::Rcreate { .. } => wire::RCREATE,
        Msg::Tread { .. } => wire::TREAD,
        Msg::Rread { .. } => wire::RREAD,
        Msg::Twrite { .. } => wire::TWRITE,
        Msg::Rwrite { .. } => wire::RWRITE,
        Msg::Tclunk { .. } => wire::TCLUNK,
        Msg::Rclunk => wire::RCLUNK,
        Msg::Tremove { .. } => wire::TREMOVE,
        Msg::Rremove => wire::RREMOVE,
        Msg::Tstat { .. } => wire::TSTAT,
        Msg::Rstat { .. } => wire::RSTAT,
        Msg::Twstat { .. } => wire::TWSTAT,
        Msg::Rwstat => wire::RWSTAT,
        Msg::Tcompound { .. } => wire::TCOMPOUND,
        Msg::Rcompound { .. } => wire::RCOMPOUND,
        Msg::Tstream { .. } => wire::TSTREAM,
        Msg::Rstream { .. } => wire::RSTREAM,
        Msg::TleaseRevoke { .. } => wire::TLEASE_REVOKE,
        Msg::RleaseAck { .. } => wire::RLEASE_ACK,
        Msg::Treclaim { .. } => wire::TRECLAIM,
        Msg::Rreclaim { .. } => wire::RRECLAIM,
        Msg::Trekey { .. } => wire::TREKEY,
        Msg::Rrekey { .. } => wire::RREKEY,
        Msg::TfaultEvent { .. } => wire::TFAULT_EVENT,
        Msg::RfaultAck { .. } => wire::RFAULT_ACK,
        Msg::Tack => wire::TACK,
        Msg::Rack => wire::RACK,
        Msg::Tsync { .. } => wire::TSYNC,
        Msg::Rsync => wire::RSYNC,
    }
}

// ---------------------------------------------------------------------------
// Little-endian writers (`convS2M`'s PBIT*)
// ---------------------------------------------------------------------------

fn p16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn p32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn p64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
/// `convS2M`'s `pstring`: a 16-bit little-endian length then the raw bytes.
fn pstr(out: &mut Vec<u8>, s: &[u8]) -> crate::Result<()> {
    let n = u16::try_from(s.len()).map_err(|_| "chan: string longer than 65535 bytes")?;
    p16(out, n);
    out.extend_from_slice(s);
    Ok(())
}
/// `convS2M`'s `pqid`: type[1] vers[4] path[8].
fn pqid(out: &mut Vec<u8>, q: &Qid) {
    out.push(q.typ);
    p32(out, q.vers);
    p64(out, q.path);
}

/// Append one message body to `out` (no `size[4] type tag[2]`).
pub fn encode_body(msg: &Msg, out: &mut Vec<u8>) -> crate::Result<()> {
    match msg {
        Msg::Tversion { msize, version, feature_mask } => {
            p32(out, *msize);
            pstr(out, version)?;
            if let Some(mask) = feature_mask {
                p32(out, *mask);
            }
        }
        Msg::Rversion { msize, version, epoch, feature_mask } => {
            p32(out, *msize);
            pstr(out, version)?;
            if let Some(epoch) = epoch {
                p16(out, *epoch);
            } else if feature_mask.is_some() {
                return Err("chan: Rversion feature mask requires epoch tail");
            }
            if let Some(mask) = feature_mask {
                p32(out, *mask);
            }
        }
        Msg::Tauth { afid, uname, aname } => {
            p32(out, *afid);
            pstr(out, uname)?;
            pstr(out, aname)?;
        }
        Msg::Rauth { aqid } => pqid(out, aqid),
        Msg::Tattach {
            fid,
            afid,
            uname,
            aname,
        } => {
            p32(out, *fid);
            p32(out, *afid);
            pstr(out, uname)?;
            pstr(out, aname)?;
        }
        Msg::Rattach { qid } => pqid(out, qid),
        Msg::Rerror { ename } => pstr(out, ename)?,
        Msg::Tflush { oldtag } => p16(out, *oldtag),
        Msg::Rflush => {}
        Msg::Twalk { fid, newfid, wname } => {
            if wname.len() > MAXWELEM {
                return Err("chan: Twalk with more than 16 names");
            }
            p32(out, *fid);
            p32(out, *newfid);
            p16(
                out,
                u16::try_from(wname.len()).map_err(|_| "chan: too many walk names")?,
            );
            for name in wname {
                pstr(out, name)?;
            }
        }
        Msg::Rwalk { wqid } => {
            if wqid.len() > MAXWELEM {
                return Err("chan: Rwalk with more than 16 qids");
            }
            p16(
                out,
                u16::try_from(wqid.len()).map_err(|_| "chan: too many walk qids")?,
            );
            for q in wqid {
                pqid(out, q);
            }
        }
        Msg::Topen { fid, mode } => {
            p32(out, *fid);
            out.push(*mode);
        }
        Msg::Ropen { qid, iounit } => {
            pqid(out, qid);
            p32(out, *iounit);
        }
        Msg::Tcreate {
            fid,
            name,
            perm,
            mode,
        } => {
            p32(out, *fid);
            pstr(out, name)?;
            p32(out, *perm);
            out.push(*mode);
        }
        Msg::Rcreate { qid, iounit } => {
            pqid(out, qid);
            p32(out, *iounit);
        }
        Msg::Tread { fid, offset, count } => {
            p32(out, *fid);
            p64(out, *offset);
            p32(out, *count);
        }
        Msg::Rread { data } => {
            p32(out, data_count(data.len())?);
            out.extend_from_slice(data);
        }
        Msg::Twrite { fid, offset, data } => {
            p32(out, *fid);
            p64(out, *offset);
            p32(out, data_count(data.len())?);
            out.extend_from_slice(data);
        }
        Msg::Rwrite { count } => p32(out, *count),
        Msg::Tclunk { fid } => p32(out, *fid),
        Msg::Rclunk => {}
        Msg::Tremove { fid } => p32(out, *fid),
        Msg::Rremove => {}
        Msg::Tstat { fid } => p32(out, *fid),
        Msg::Rstat { stat } => pstr(out, stat)?,
        Msg::Twstat { fid, stat } => {
            p32(out, *fid);
            pstr(out, stat)?;
        }
        Msg::Rwstat => {}
        Msg::Tcompound { num_ops, op_stream } => {
            p16(out, *num_ops);
            out.extend_from_slice(op_stream);
        }
        Msg::Rcompound {
            num_completed,
            status,
            result_stream,
        } => {
            p16(out, *num_completed);
            p16(out, *status);
            out.extend_from_slice(result_stream);
        }
        Msg::Tstream {
            fid_handle,
            stream_id,
            flags,
            offset,
            count,
            data,
        } => {
            if !data.is_empty() && data_count(data.len())? != *count {
                return Err("chan: stream write count does not match data");
            }
            out.extend_from_slice(fid_handle);
            p32(out, *stream_id);
            p64(out, *offset);
            p32(out, *count);
            p16(out, *flags);
            p16(out, 0);
            out.extend_from_slice(data);
        }
        Msg::Rstream {
            stream_id,
            chunk_seq,
            data,
        } => {
            p32(out, *stream_id);
            p64(out, *chunk_seq);
            p32(out, data_count(data.len())?);
            out.extend_from_slice(data);
        }
        Msg::TleaseRevoke {
            qid_path,
            lease_gen,
            target_mode,
            num_blocks,
            block_ranges,
        } => {
            lease_ranges_len(*num_blocks, block_ranges.len())?;
            p64(out, *qid_path);
            p64(out, *lease_gen);
            out.push(*target_mode);
            p32(out, *num_blocks);
            out.extend_from_slice(block_ranges);
        }
        Msg::RleaseAck {
            qid_path,
            lease_gen,
            client_status,
        } => {
            p64(out, *qid_path);
            p64(out, *lease_gen);
            out.push(*client_status);
        }
        Msg::Treclaim {
            old_handle,
            target_epoch,
            client_token,
        } => {
            out.extend_from_slice(old_handle);
            p16(out, *target_epoch);
            out.extend_from_slice(client_token);
        }
        Msg::Rreclaim {
            new_handle,
            recovery_status,
        } => {
            out.extend_from_slice(new_handle);
            p16(out, *recovery_status);
        }
        Msg::Trekey {
            kind,
            generation,
            confirm,
        } => encode_rekey(out, *kind, *generation, confirm)?,
        Msg::Rrekey {
            kind,
            generation,
            confirm,
        } => encode_rekey(out, *kind, *generation, confirm)?,
        Msg::TfaultEvent { event } => {
            event.validate().map_err(|_| "chan: invalid Tfault_event body")?;
            out.extend_from_slice(&event.encode());
        }
        Msg::RfaultAck { ack } => out.extend_from_slice(&ack.encode()),
        Msg::Tack | Msg::Rack => {}
        Msg::Tsync { lease_generation } => p64(out, *lease_generation),
        Msg::Rsync => {}
    }
    Ok(())
}

/// `Tlease_revoke` carries exactly `num_blocks` eight-byte ranges.
fn lease_ranges_len(num_blocks: u32, len: usize) -> crate::Result<()> {
    let expected = usize::try_from(num_blocks)
        .ok()
        .and_then(|n| n.checked_mul(8))
        .ok_or("chan: TleaseRevoke block count overflows")?;
    if len != expected {
        return Err("chan: TleaseRevoke block_ranges length mismatch");
    }
    Ok(())
}

/// The 37-byte re-key body: `kind[1] generation[4] confirm[32]` (P3).
fn encode_rekey(
    out: &mut Vec<u8>,
    kind: u8,
    generation: u32,
    confirm: &[u8; 32],
) -> crate::Result<()> {
    if kind > REKEY_CANCEL {
        return Err("chan: unknown re-key kind");
    }
    out.push(kind);
    p32(out, generation);
    out.extend_from_slice(confirm);
    Ok(())
}

/// A buffer length as the wire's 32-bit count, checked, never narrowed.
fn data_count(n: usize) -> crate::Result<u32> {
    u32::try_from(n).map_err(|_| "chan: data length exceeds 32 bits")
}

// ---------------------------------------------------------------------------
// A checked little-endian reader with exact-consumption
// ---------------------------------------------------------------------------

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn new(b: &'a [u8]) -> Cur<'a> {
        Cur { b, p: 0 }
    }

    fn bytes(&mut self, n: usize) -> crate::Result<&'a [u8]> {
        let end = self
            .p
            .checked_add(n)
            .ok_or("chan: body offset overflows")?;
        let s = self.b.get(self.p..end).ok_or("chan: truncated body")?;
        self.p = end;
        Ok(s)
    }

    fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }

    fn u8(&mut self) -> crate::Result<u8> {
        let s = self.bytes(1)?;
        Ok(s[0])
    }

    fn u16(&mut self) -> crate::Result<u16> {
        let a: [u8; 2] = self.bytes(2)?.try_into().map_err(|_| "chan: truncated body")?;
        Ok(u16::from_le_bytes(a))
    }

    fn u32(&mut self) -> crate::Result<u32> {
        let a: [u8; 4] = self.bytes(4)?.try_into().map_err(|_| "chan: truncated body")?;
        Ok(u32::from_le_bytes(a))
    }

    fn u64(&mut self) -> crate::Result<u64> {
        let a: [u8; 8] = self.bytes(8)?.try_into().map_err(|_| "chan: truncated body")?;
        Ok(u64::from_le_bytes(a))
    }

    fn string(&mut self) -> crate::Result<Vec<u8>> {
        let n = usize::from(self.u16()?);
        Ok(self.bytes(n)?.to_vec())
    }

    fn qid(&mut self) -> crate::Result<Qid> {
        let typ = self.u8()?;
        let vers = self.u32()?;
        let path = self.u64()?;
        Ok(Qid { path, vers, typ })
    }

    /// A fixed-size byte array (a token or a key confirmation).
    fn array<const N: usize>(&mut self) -> crate::Result<[u8; N]> {
        self.bytes(N)?.try_into().map_err(|_| "chan: truncated body")
    }

    /// Everything left in the body, consuming it (the variable opaque tail).
    fn rest(&mut self) -> Vec<u8> {
        let out = self.b.get(self.p..).unwrap_or(&[]).to_vec();
        self.p = self.b.len();
        out
    }

    fn done(&self) -> crate::Result<()> {
        if self.p == self.b.len() {
            Ok(())
        } else {
            Err("chan: trailing bytes after the body")
        }
    }
}

/// The caller's final `cur.done()` rejects even zero trailing bytes.
fn take_data(cur: &mut Cur<'_>) -> crate::Result<Vec<u8>> {
    let count = usize::try_from(cur.u32()?).map_err(|_| "chan: data count too large")?;
    Ok(cur.bytes(count)?.to_vec())
}

/// Decode one message body of type `typ` (no `size[4] type tag[2]`).
pub fn decode_body(typ: u8, body: &[u8]) -> crate::Result<Msg> {
    let mut cur = Cur::new(body);
    let msg = match typ {
        wire::TVERSION => {
            let msize = cur.u32()?;
            let version = cur.string()?;
            let feature_mask = match cur.remaining() {
                0 => None,
                4 => Some(cur.u32()?),
                _ => return Err("chan: Tversion has an invalid optional tail"),
            };
            Msg::Tversion { msize, version, feature_mask }
        }
        wire::RVERSION => {
            let msize = cur.u32()?;
            let version = cur.string()?;
            let (epoch, feature_mask) = match cur.remaining() {
                0 => (None, None),
                2 => (Some(cur.u16()?), None),
                6 => {
                    let epoch = cur.u16()?;
                    (Some(epoch), Some(cur.u32()?))
                }
                _ => return Err("chan: Rversion has an invalid optional tail"),
            };
            Msg::Rversion { msize, version, epoch, feature_mask }
        }
        wire::TAUTH => Msg::Tauth {
            afid: cur.u32()?,
            uname: cur.string()?,
            aname: cur.string()?,
        },
        wire::RAUTH => Msg::Rauth { aqid: cur.qid()? },
        wire::TATTACH => Msg::Tattach {
            fid: cur.u32()?,
            afid: cur.u32()?,
            uname: cur.string()?,
            aname: cur.string()?,
        },
        wire::RATTACH => Msg::Rattach { qid: cur.qid()? },
        wire::RERROR => Msg::Rerror {
            ename: cur.string()?,
        },
        wire::TFLUSH => Msg::Tflush {
            oldtag: cur.u16()?,
        },
        wire::RFLUSH => Msg::Rflush,
        wire::TWALK => {
            let fid = cur.u32()?;
            let newfid = cur.u32()?;
            let n = usize::from(cur.u16()?);
            if n > MAXWELEM {
                return Err("chan: Twalk with more than 16 names");
            }
            let mut wname = Vec::with_capacity(n);
            for _ in 0..n {
                wname.push(cur.string()?);
            }
            Msg::Twalk { fid, newfid, wname }
        }
        wire::RWALK => {
            let n = usize::from(cur.u16()?);
            if n > MAXWELEM {
                return Err("chan: Rwalk with more than 16 qids");
            }
            let mut wqid = Vec::with_capacity(n);
            for _ in 0..n {
                wqid.push(cur.qid()?);
            }
            Msg::Rwalk { wqid }
        }
        wire::TOPEN => Msg::Topen {
            fid: cur.u32()?,
            mode: cur.u8()?,
        },
        wire::ROPEN => Msg::Ropen {
            qid: cur.qid()?,
            iounit: cur.u32()?,
        },
        wire::TCREATE => Msg::Tcreate {
            fid: cur.u32()?,
            name: cur.string()?,
            perm: cur.u32()?,
            mode: cur.u8()?,
        },
        wire::RCREATE => Msg::Rcreate {
            qid: cur.qid()?,
            iounit: cur.u32()?,
        },
        wire::TREAD => Msg::Tread {
            fid: cur.u32()?,
            offset: cur.u64()?,
            count: cur.u32()?,
        },
        wire::RREAD => Msg::Rread {
            data: take_data(&mut cur)?,
        },
        wire::TWRITE => {
            let fid = cur.u32()?;
            let offset = cur.u64()?;
            let data = take_data(&mut cur)?;
            Msg::Twrite { fid, offset, data }
        }
        wire::RWRITE => Msg::Rwrite { count: cur.u32()? },
        wire::TCLUNK => Msg::Tclunk { fid: cur.u32()? },
        wire::RCLUNK => Msg::Rclunk,
        wire::TREMOVE => Msg::Tremove { fid: cur.u32()? },
        wire::RREMOVE => Msg::Rremove,
        wire::TSTAT => Msg::Tstat { fid: cur.u32()? },
        wire::RSTAT => Msg::Rstat {
            stat: cur.string()?,
        },
        wire::TWSTAT => Msg::Twstat {
            fid: cur.u32()?,
            stat: cur.string()?,
        },
        wire::RWSTAT => Msg::Rwstat,
        wire::TCOMPOUND => Msg::Tcompound {
            num_ops: cur.u16()?,
            op_stream: cur.rest(),
        },
        wire::RCOMPOUND => Msg::Rcompound {
            num_completed: cur.u16()?,
            status: cur.u16()?,
            result_stream: cur.rest(),
        },
        wire::TSTREAM => {
            let fid_handle = cur.array()?;
            let stream_id = cur.u32()?;
            let offset = cur.u64()?;
            let count = cur.u32()?;
            let flags = cur.u16()?;
            let _reserved = cur.u16()?;
            // With no tail, count is the read request length or control credit.
            let data = if cur.done().is_ok() {
                Vec::new()
            } else {
                cur.bytes(count as usize)?.to_vec()
            };
            Msg::Tstream { fid_handle, stream_id, flags, offset, count, data }
        }
        wire::RSTREAM => Msg::Rstream {
            stream_id: cur.u32()?,
            chunk_seq: cur.u64()?,
            data: take_data(&mut cur)?,
        },
        wire::TLEASE_REVOKE => {
            let qid_path = cur.u64()?;
            let lease_gen = cur.u64()?;
            let target_mode = cur.u8()?;
            let num_blocks = cur.u32()?;
            lease_ranges_len(num_blocks, cur.remaining())?;
            Msg::TleaseRevoke {
                qid_path,
                lease_gen,
                target_mode,
                num_blocks,
                block_ranges: cur.rest(),
            }
        }
        wire::RLEASE_ACK => Msg::RleaseAck {
            qid_path: cur.u64()?,
            lease_gen: cur.u64()?,
            client_status: cur.u8()?,
        },
        wire::TRECLAIM => Msg::Treclaim {
            old_handle: cur.array()?,
            target_epoch: cur.u16()?,
            client_token: cur.array()?,
        },
        wire::RRECLAIM => Msg::Rreclaim {
            new_handle: cur.array()?,
            recovery_status: cur.u16()?,
        },
        wire::TREKEY => {
            let kind = cur.u8()?;
            if kind > REKEY_CANCEL {
                return Err("chan: unknown re-key kind");
            }
            Msg::Trekey {
                kind,
                generation: cur.u32()?,
                confirm: cur.array()?,
            }
        }
        wire::RREKEY => {
            let kind = cur.u8()?;
            if kind > REKEY_CANCEL {
                return Err("chan: unknown re-key kind");
            }
            Msg::Rrekey {
                kind,
                generation: cur.u32()?,
                confirm: cur.array()?,
            }
        }
        wire::TFAULT_EVENT => {
            let bytes = cur.bytes(crate::ras::RAS_EVENT_BODY_LEN)?;
            Msg::TfaultEvent { event: crate::ras::RasEvent::decode(bytes)? }
        }
        wire::RFAULT_ACK => {
            let bytes = cur.bytes(crate::ras::RFAULT_ACK_BODY_LEN)?;
            Msg::RfaultAck { ack: crate::ras::RasAck::decode(bytes)? }
        }
        wire::TACK => Msg::Tack,
        wire::RACK => Msg::Rack,
        wire::TSYNC => Msg::Tsync { lease_generation: cur.u64()? },
        wire::RSYNC => Msg::Rsync,
        _ => return Err("chan: unknown opcode"),
    };
    cur.done()?;
    Ok(msg)
}
