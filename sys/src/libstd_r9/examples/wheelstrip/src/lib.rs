//! `wheelstrip`: evidence-only. A one-file 9P tree whose `mouse` is the
//! source `/dev/mouse` with the wheel bits (8, 16) cleared, so a reader sees
//! the legacy stream of a kernel without wheel pulses. A record whose only
//! change was a wheel bit is dropped; resize records pass unchanged.
//!
//! Each open of `mouse` opens the source once, so the source's single opener
//! is whoever opened `mouse`. Reads block in the source: the server answers
//! one message at a time, so only one reader should use it (rio).

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use r9_9p::{DMDIR, Fid, Handler, ORDWR, OREAD, OWRITE, Qid, Result, Stat, VolatilityClass};
use r9_draw::input::{
    MOUSE_PACKET_LEN, MouseEvent, SCROLL_DOWN, SCROLL_UP, encode_mouse_packet, parse_mouse_packet,
};

pub const USAGE: &str = "usage: wheelstrip mtpt [source]";
pub const DEFAULT_SOURCE: &str = "/dev/mouse";
const WHEEL: i32 = SCROLL_UP | SCROLL_DOWN;
const ROOT: u64 = 0;
const MOUSE: u64 = 1;

/// The record filter.
#[derive(Debug, Default)]
pub struct Strip {
    last: Option<(i32, i32, i32)>,
}

impl Strip {
    pub fn filter(&mut self, ev: MouseEvent) -> Option<MouseEvent> {
        if ev.resized {
            self.last = None;
            return Some(ev);
        }
        let buttons = ev.buttons & !WHEEL;
        let key = (ev.xy.x, ev.xy.y, buttons);
        if self.last == Some(key) {
            return None;
        }
        self.last = Some(key);
        Some(MouseEvent { buttons, ..ev })
    }
}

pub trait Device: Read + Write {}
impl<T: Read + Write> Device for T {}

/// Opens the source for a 9P open mode (`OREAD`, `OWRITE`, `ORDWR`).
pub type Opener = Box<dyn FnMut(u8) -> io::Result<Box<dyn Device>>>;

pub struct Open {
    source: Box<dyn Device>,
    strip: Strip,
    pending: Vec<u8>,
}

pub enum Node {
    Root,
    Mouse(Option<Open>),
}

pub struct WheelStrip {
    opener: Opener,
}

impl WheelStrip {
    pub fn new(opener: Opener) -> Self {
        Self { opener }
    }
}

fn qid(path: u64) -> Qid {
    if path == ROOT { Qid::new(Qid::QTDIR, 0, ROOT) } else { Qid::new(0, 0, path) }
}

fn stat_of(path: u64) -> Stat {
    let (name, mode) =
        if path == ROOT { (&b"/"[..], DMDIR | 0o555) } else { (&b"mouse"[..], 0o666) };
    Stat {
        r#type: 0,
        dev: 0,
        qid: qid(path),
        mode,
        atime: 0,
        mtime: 0,
        length: 0,
        name: name.to_vec(),
        uid: b"sys".to_vec(),
        gid: b"sys".to_vec(),
        muid: b"sys".to_vec(),
    }
}

/// The next filtered record from the source, as wire bytes.
fn next_record(open: &mut Open) -> io::Result<Vec<u8>> {
    loop {
        let mut packet = [0u8; MOUSE_PACKET_LEN];
        open.source.read_exact(&mut packet)?;
        if let Some(ev) = open.strip.filter(parse_mouse_packet(&packet)?) {
            return Ok(encode_mouse_packet(&ev)?.to_vec());
        }
    }
}

impl Handler for WheelStrip {
    type Aux = Node;

    fn name(&self) -> &str {
        "wheelstrip"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
        if !aname.is_empty() {
            return Err("invalid attach specifier".into());
        }
        fid.aux = Some(Node::Root);
        Ok(qid(ROOT))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> Result<()> {
        to.aux = Some(match from.aux {
            Some(Node::Mouse(_)) => Node::Mouse(None),
            _ => Node::Root,
        });
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> Result<Qid> {
        match (&fid.aux, name) {
            (Some(Node::Root), b"..") => Ok(qid(ROOT)),
            (Some(Node::Root), b"mouse") => {
                fid.aux = Some(Node::Mouse(None));
                Ok(qid(MOUSE))
            }
            _ => Err("file does not exist".into()),
        }
    }

    fn open(&mut self, fid: &mut Fid<Node>, mode: u8) -> Result<(Qid, u32)> {
        match &mut fid.aux {
            Some(Node::Root) if mode & 3 == OREAD => Ok((qid(ROOT), 0)),
            Some(Node::Root) => Err("permission denied".into()),
            Some(Node::Mouse(slot)) => {
                let access = mode & 3;
                if ![OREAD, OWRITE, ORDWR].contains(&access) {
                    return Err("permission denied".into());
                }
                let source = (self.opener)(access).map_err(|e| e.to_string())?;
                *slot = Some(Open { source, strip: Strip::default(), pending: Vec::new() });
                Ok((qid(MOUSE), 0))
            }
            None => Err("file does not exist".into()),
        }
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        match &mut fid.aux {
            Some(Node::Root) => {
                let record = stat_of(MOUSE).to_vec().ok_or("stat too large")?;
                if offset != 0 || buf.len() < record.len() {
                    return Ok(0);
                }
                buf[..record.len()].copy_from_slice(&record);
                Ok(record.len())
            }
            Some(Node::Mouse(Some(open))) => {
                if open.pending.is_empty() {
                    open.pending = next_record(open).map_err(|e| e.to_string())?;
                }
                let n = buf.len().min(open.pending.len());
                buf[..n].copy_from_slice(&open.pending[..n]);
                open.pending.drain(..n);
                Ok(n)
            }
            _ => Err("file not open".into()),
        }
    }

    fn write(&mut self, fid: &mut Fid<Node>, _offset: i64, data: &[u8]) -> Result<u32> {
        match &mut fid.aux {
            Some(Node::Mouse(Some(open))) => {
                let n = open.source.write(data).map_err(|e| e.to_string())?;
                u32::try_from(n).map_err(|_| "write too long".to_string())
            }
            _ => Err("permission denied".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> Result<Stat> {
        match fid.aux {
            Some(Node::Root) => Ok(stat_of(ROOT)),
            Some(Node::Mouse(_)) => Ok(stat_of(MOUSE)),
            None => Err("file does not exist".into()),
        }
    }

    fn volatility(&self, fid: &Fid<Node>) -> VolatilityClass {
        match fid.aux {
            Some(Node::Root) | Some(Node::Mouse(_)) => VolatilityClass::Volatile,
            None => VolatilityClass::Volatile,
        }
    }

    fn stream_marked(&self, fid: &Fid<Node>) -> bool {
        matches!(fid.aux, Some(Node::Mouse(_)))
    }

    fn stream_read(
        &mut self,
        fid: &mut Fid<Node>,
        _stream_id: u32,
        _offset: u64,
        count: u32,
        _deadline_ns: Option<u64>,
    ) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; count as usize];
        let n = self.read(fid, 0, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    fn stream_write(
        &mut self,
        fid: &mut Fid<Node>,
        _stream_id: u32,
        offset: u64,
        data: &[u8],
        _deadline_ns: Option<u64>,
    ) -> Result<u32> {
        let offset = i64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        self.write(fid, offset, data)
    }

    fn stream_credit(&mut self, _fid: &mut Fid<Node>, _stream_id: u32, count: u32) -> Result<u32> {
        Ok(count)
    }
}

/// Serves the tree on `conn` until its end of file, opening `source` per open.
pub fn serve_on<C: Read + Write>(conn: &mut C, source: &str) -> io::Result<()> {
    let path = source.to_owned();
    let opener: Opener = Box::new(move |access| {
        let file = std::fs::OpenOptions::new()
            .read(access != OWRITE)
            .write(access != OREAD)
            .open(&path)?;
        Ok(Box::new(file) as Box<dyn Device>)
    });
    r9_9p::serve(conn, &mut WheelStrip::new(opener))
}

/// `wheelstrip mtpt [source]` → `(mtpt, source)`.
pub fn parse_args(args: &[String]) -> std::result::Result<(String, String), String> {
    match args {
        [mtpt] if !mtpt.starts_with('-') => Ok((mtpt.clone(), DEFAULT_SOURCE.to_owned())),
        [mtpt, source] if !mtpt.starts_with('-') => Ok((mtpt.clone(), source.clone())),
        _ => Err(USAGE.to_owned()),
    }
}
