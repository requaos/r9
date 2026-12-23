//! devras — `/dev/ras/events` and `/dev/ras/overflow` (P3; spec §6.2).
//!
//! ASCII views remain the default.  Opening with the OBIN binary latch
//! (`O_BINARY`, propagated from `EXT_OBINARY`) selects fixed little-endian
//! records: 60-byte event records and one 8-byte overflow count.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::dat::{Chan, Qid, StatWriter, OMASK, OREAD, QTDIR, QTFILE};
use crate::mcslock::{Lock, LockNode};
use crate::ras::{OpenFormat, RAS_EVENT_BODY_LEN, RasEventRing};
use crate::Result;

/// Device-table index for `#r` (devras).  Kept beside the device to avoid
/// touching the shared dat registry for a P3-only device.
pub const DEV_RAS: usize = 19;

const ROOT_PATH: u64 = 0;
const EVENTS_PATH: u64 = 1;
const OVERFLOW_PATH: u64 = 2;
const OVERFLOW_BINARY_LEN: usize = 8;

static DEV_RING: Lock<Option<Arc<Lock<RasEventRing>>>> = Lock::new("devras-ring", None);

/// Bind the device's backing ring to a session's ring.
pub fn install_ring(ring: Arc<Lock<RasEventRing>>) {
    let node = LockNode::new();
    *DEV_RING.lock(&node) = Some(ring);
}

/// Detach the backing ring (returns to an empty view).
pub fn reset_ring() {
    let node = LockNode::new();
    *DEV_RING.lock(&node) = None;
}

fn current_ring() -> Option<Arc<Lock<RasEventRing>>> {
    let node = LockNode::new();
    DEV_RING.lock(&node).clone()
}

/// The `/dev/ras` root directory chan.
pub fn attach() -> Chan {
    Chan::new(DEV_RAS, Qid { path: ROOT_PATH, vers: 0, typ: QTDIR }, 0)
}

/// Walk one component from the root: `events` or `overflow`.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("devras: walk of a non-directory");
    }
    if c.qid.path != ROOT_PATH {
        return Err("devras: walk under a file");
    }
    let path = match name {
        b"events" => EVENTS_PATH,
        b"overflow" => OVERFLOW_PATH,
        _ => return Err("devras: no such file"),
    };
    let mut nc = Chan::new(DEV_RAS, Qid { path, vers: 0, typ: QTFILE }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open the directory or a read-only file; the OBIN latch is stored per open.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    if access != OREAD {
        return Err("devras: files open OREAD only");
    }
    let format = OpenFormat::from_open_mode(mode);
    if format.is_binary() && c.qid.path == ROOT_PATH {
        return Err("devras: binary format applies to files only");
    }
    if c.qid.path != ROOT_PATH && c.qid.path != EVENTS_PATH && c.qid.path != OVERFLOW_PATH {
        return Err("devras: open of unknown file");
    }
    let stored = format.apply_open_mode(access);
    let mut nc = Chan::new(c.dev, c.qid, stored);
    nc.path = c.path.clone();
    Ok(nc)
}

fn hex_source(source: &[u8; 16], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in source {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn ascii_events(ring: &RasEventRing) -> Vec<u8> {
    let mut out = String::new();
    for event in ring.iter() {
        let _ = write!(
            out,
            "seq={} kind={} severity={} affected={} source=",
            event.event_seq, event.event_kind as u16, event.severity as u8, event.affected_id
        );
        hex_source(&event.source_node_id, &mut out);
        let _ = writeln!(
            out,
            " pid={} proc_gen={} timestamp_ns={} eta_ns={}",
            event.pid, event.proc_gen, event.timestamp_ns, event.eta_ns
        );
    }
    out.into_bytes()
}

fn serve_at(content: &[u8], buf: &mut [u8], off: u64) -> usize {
    let start = usize::try_from(off).unwrap_or(usize::MAX).min(content.len());
    let avail = &content[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    n
}

fn read_events(format: OpenFormat, buf: &mut [u8], off: u64) -> Result<u64> {
    if format.is_binary() {
        if format.version() != 1 {
            return Err("devras: unsupported binary events format version");
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if off % RAS_EVENT_BODY_LEN as u64 != 0 {
            return Err("ras: binary event offset is not 60-byte aligned");
        }
        if buf.len() % RAS_EVENT_BODY_LEN != 0 {
            return Err("ras: binary event read is a partial record");
        }
        let start = usize::try_from(off / RAS_EVENT_BODY_LEN as u64).unwrap_or(usize::MAX);
        let want = buf.len() / RAS_EVENT_BODY_LEN;
        let Some(ring) = current_ring() else { return Ok(0) };
        let node = LockNode::new();
        let ring = ring.lock(&node);
        let mut written = 0usize;
        for event in ring.iter().skip(start).take(want) {
            let record = event.encode();
            buf[written..written + RAS_EVENT_BODY_LEN].copy_from_slice(&record);
            written += RAS_EVENT_BODY_LEN;
        }
        Ok(written as u64)
    } else {
        let content = match current_ring() {
            Some(ring) => {
                let node = LockNode::new();
                ascii_events(&ring.lock(&node))
            }
            None => Vec::new(),
        };
        Ok(serve_at(&content, buf, off) as u64)
    }
}

fn read_overflow(format: OpenFormat, buf: &mut [u8], off: u64) -> Result<u64> {
    let count = match current_ring() {
        Some(ring) => {
            let node = LockNode::new();
            ring.lock(&node).overflow_count()
        }
        None => 0,
    };
    if format.is_binary() {
        if format.version() != 1 {
            return Err("devras: unsupported binary overflow format version");
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if off % OVERFLOW_BINARY_LEN as u64 != 0 {
            return Err("ras: binary overflow offset is not 8-byte aligned");
        }
        if off >= OVERFLOW_BINARY_LEN as u64 {
            return Ok(0);
        }
        if buf.len() < OVERFLOW_BINARY_LEN {
            return Err("ras: binary overflow read is truncated");
        }
        buf[..OVERFLOW_BINARY_LEN].copy_from_slice(&count.to_le_bytes());
        Ok(OVERFLOW_BINARY_LEN as u64)
    } else {
        let mut out = String::new();
        let _ = writeln!(out, "{count}");
        Ok(serve_at(out.as_bytes(), buf, off) as u64)
    }
}

/// Read `/dev/ras/events` or `/dev/ras/overflow` in the format latched at open.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let format = OpenFormat::from_open_mode(c.mode);
    let n = match c.qid.path {
        EVENTS_PATH => read_events(format, buf, off)?,
        OVERFLOW_PATH => read_overflow(format, buf, off)?,
        _ => return Err("devras: read of a directory or unknown node"),
    };
    if offset == u64::MAX {
        c.offset += n;
    }
    Ok(n)
}

fn content_length(path: u64, format: OpenFormat) -> u64 {
    match path {
        EVENTS_PATH => {
            if format.is_binary() {
                let count = current_ring().map_or(0, |ring| {
                    let node = LockNode::new();
                    ring.lock(&node).len() as u64
                });
                count * RAS_EVENT_BODY_LEN as u64
            } else {
                let len = current_ring().map_or(0, |ring| {
                    let node = LockNode::new();
                    ascii_events(&ring.lock(&node)).len() as u64
                });
                len
            }
        }
        OVERFLOW_PATH => {
            if format.is_binary() {
                OVERFLOW_BINARY_LEN as u64
            } else {
                let count = current_ring().map_or(0, |ring| {
                    let node = LockNode::new();
                    ring.lock(&node).overflow_count()
                });
                let mut out = String::new();
                let _ = writeln!(out, "{count}");
                out.len() as u64
            }
        }
        _ => 0,
    }
}

/// Stat record for a devras chan.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let (name, mode, length) = match c.qid.path {
        ROOT_PATH => (b"ras".as_slice(), 0x8000_0000 | 0o555, 0),
        EVENTS_PATH => (
            b"events".as_slice(),
            0o444,
            content_length(EVENTS_PATH, OpenFormat::from_open_mode(c.mode)),
        ),
        OVERFLOW_PATH => (
            b"overflow".as_slice(),
            0o444,
            content_length(OVERFLOW_PATH, OpenFormat::from_open_mode(c.mode)),
        ),
        _ => return Err("devras: stat of unknown node"),
    };
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devras: stat buffer too small");
    }
    let mut w = StatWriter::new(sb);
    w.u16(0);
    w.u32(DEV_RAS as u32);
    w.u8(c.qid.typ);
    w.u32(c.qid.vers);
    w.u64(c.qid.path);
    w.u32(mode);
    w.u32(0);
    w.u32(0);
    w.u64(length);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda");
    Ok(w.finish())
}
