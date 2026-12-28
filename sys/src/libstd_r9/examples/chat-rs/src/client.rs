#![forbid(unsafe_code)]

//! A small 9P2000 client for the `/mnt/chat` tree.
//!
//! The client is transport-agnostic: any `Read + Write` pair works, and
//! [`loopback`] builds a pair of in-memory channels around a [`ChatServer`]
//! for host tests and the interactive binary.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use crypto::identity::Uid;
use r9_9p::{Msg, NOFID, NOTAG, OREAD, OWRITE};

use crate::model::{MemberPerms, Message, RoomInfo, RoomMode, decode_record};
use crate::srv::ChatServer;

/// A duplex byte stream.
pub trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// A 9P client error.
pub type ClientResult<T> = Result<T, String>;

/// One `/mnt/chat` client.
pub struct ChatClient {
    conn: Box<dyn ReadWrite>,
    msize: u32,
    next_tag: u16,
    next_fid: u32,
    root_fid: u32,
}

impl ChatClient {
    /// Exchange a version and attach as `uname`.
    pub fn connect(conn: Box<dyn ReadWrite>, uname: &str) -> ClientResult<Self> {
        let mut client = Self { conn, msize: 64 * 1024, next_tag: 1, next_fid: 1, root_fid: 0 };
        let asked = client.msize;
        let reply = client.request(Msg::Tversion {
            tag: NOTAG,
            msize: asked,
            version: b"9P2000".to_vec(),
        })?;
        match reply {
            Msg::Rversion { msize, version, .. } => {
                if version != b"9P2000" {
                    return Err(format!("server speaks {}", String::from_utf8_lossy(&version)));
                }
                client.msize = msize.min(asked).max(4096);
            }
            other => return Err(format!("unexpected version reply: {other:?}")),
        }
        let tag = client.tag();
        let reply = client.request(Msg::Tattach {
            tag,
            fid: client.root_fid,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: Vec::new(),
        })?;
        match reply {
            Msg::Rattach { .. } => Ok(client),
            other => Err(format!("unexpected attach reply: {other:?}")),
        }
    }

    fn tag(&mut self) -> u16 {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        tag
    }

    fn fid(&mut self) -> u32 {
        let fid = self.next_fid;
        self.next_fid = self.next_fid.wrapping_add(1).max(1);
        if self.next_fid == self.root_fid {
            self.next_fid += 1;
        }
        fid
    }

    fn request(&mut self, message: Msg) -> ClientResult<Msg> {
        let tag = message.tag();
        let bytes = message.to_vec().ok_or_else(|| String::from("message too long"))?;
        r9_9p::write_message(&mut self.conn, &bytes)
            .map_err(|err| format!("write 9P request: {err}"))?;
        let bytes = r9_9p::read_message(&mut self.conn, self.msize as usize)
            .map_err(|err| format!("read 9P reply: {err}"))?
            .ok_or_else(|| String::from("server closed the 9P conversation"))?;
        let (reply, _) = Msg::decode(&bytes).ok_or_else(|| String::from("bad 9P reply"))?;
        if reply.tag() != tag {
            return Err(format!("reply tag {} for request {tag}", reply.tag()));
        }
        if let Msg::Rerror { ename, .. } = &reply {
            return Err(String::from_utf8_lossy(ename).into_owned());
        }
        Ok(reply)
    }

    fn walk(&mut self, from: u32, names: &[&str]) -> ClientResult<u32> {
        if names.is_empty() {
            return Ok(from);
        }
        let fid = self.fid();
        let wname = names.iter().map(|name| name.as_bytes().to_vec()).collect();
        let tag = self.tag();
        let reply = self.request(Msg::Twalk { tag, fid: from, newfid: fid, wname })?;
        match reply {
            Msg::Rwalk { wqid, .. } if wqid.len() == names.len() => Ok(fid),
            Msg::Rwalk { wqid, .. } => {
                Err(format!("walk had {} of {} elements", wqid.len(), names.len()))
            }
            other => Err(format!("unexpected walk reply: {other:?}")),
        }
    }

    fn open(&mut self, fid: u32, mode: u8) -> ClientResult<()> {
        let tag = self.tag();
        match self.request(Msg::Topen { tag, fid, mode })? {
            Msg::Ropen { .. } => Ok(()),
            other => Err(format!("unexpected open reply: {other:?}")),
        }
    }

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        let _ = self.request(Msg::Tclunk { tag, fid });
    }

    /// Read a whole file relative to `/mnt/chat`.
    pub fn read_file(&mut self, path: &str) -> ClientResult<Vec<u8>> {
        let names: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let fid = self.walk(self.root_fid, &names)?;
        self.open(fid, OREAD)?;
        let mut out = Vec::new();
        let mut offset = 0i64;
        loop {
            let count = (self.msize.saturating_sub(32)).max(1024);
            let tag = self.tag();
            let reply = self.request(Msg::Tread { tag, fid, offset, count })?;
            match reply {
                Msg::Rread { data, .. } => {
                    if data.is_empty() {
                        break;
                    }
                    offset += data.len() as i64;
                    out.extend_from_slice(&data);
                }
                other => {
                    self.clunk(fid);
                    return Err(format!("unexpected read reply: {other:?}"));
                }
            }
        }
        self.clunk(fid);
        Ok(out)
    }

    /// Write a whole file relative to `/mnt/chat`.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> ClientResult<()> {
        let names: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let fid = self.walk(self.root_fid, &names)?;
        self.open(fid, OWRITE)?;
        let tag = self.tag();
        let reply = self.request(Msg::Twrite { tag, fid, offset: 0, data: data.to_vec() })?;
        self.clunk(fid);
        match reply {
            Msg::Rwrite { count: written, .. } if written as usize == data.len() => Ok(()),
            Msg::Rwrite { count: written, .. } => {
                Err(format!("short write: {written} of {}", data.len()))
            }
            other => Err(format!("unexpected write reply: {other:?}")),
        }
    }

    /// The visible room table.
    pub fn list_rooms(&mut self) -> ClientResult<Vec<RoomInfo>> {
        let text = self.read_file("ctl")?;
        let text = String::from_utf8_lossy(&text);
        let mut rooms = Vec::new();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if words.next() != Some("room") {
                continue;
            }
            let Some(name) = words.next() else { continue };
            let Some(mode) = words.next().and_then(RoomMode::parse) else { continue };
            let Some(owner) = words.next().and_then(|value| value.parse::<Uid>().ok()) else {
                continue;
            };
            let _member_count =
                words.next().and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
            let messages = words.next().and_then(|value| value.parse().ok()).unwrap_or(0);
            rooms.push(RoomInfo {
                name: name.to_owned(),
                mode,
                owner,
                members: Default::default(),
                messages,
            });
        }
        for room in &mut rooms {
            if let Ok(members) = self.members(&room.name) {
                room.members = members.into_iter().map(|(uid, _, _)| uid).collect();
            }
        }
        Ok(rooms)
    }

    /// Read and decode a room transcript.
    pub fn transcript(&mut self, room: &str) -> ClientResult<Vec<Message>> {
        let path = format!("{room}/log");
        let text = self.read_file(&path)?;
        let text = String::from_utf8_lossy(&text);
        let mut messages = Vec::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            if let Some(mut message) = decode_record(line) {
                message.room = room.to_owned();
                messages.push(message);
            }
        }
        Ok(messages)
    }

    /// Append a message to a room.
    pub fn post(&mut self, room: &str, body: &str) -> ClientResult<()> {
        self.write_file(&format!("{room}/post"), body.as_bytes())
    }

    /// Read a room's membership table.
    pub fn members(&mut self, room: &str) -> ClientResult<Vec<(Uid, String, MemberPerms)>> {
        let text = self.read_file(&format!("{room}/members"))?;
        let text = String::from_utf8_lossy(&text);
        let mut members = Vec::new();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if words.next() != Some("uid") {
                continue;
            }
            let Some(uid) = words.next().and_then(|value| value.parse().ok()) else { continue };
            let name = words.next().unwrap_or("unknown").to_owned();
            let perms = words.next().and_then(MemberPerms::parse).unwrap_or_default();
            members.push((uid, name, perms));
        }
        Ok(members)
    }
}

/// One side of an in-memory channel pair.
pub struct ChannelConn {
    incoming: Receiver<Vec<u8>>,
    outgoing: Sender<Vec<u8>>,
    pending: VecDeque<u8>,
}

impl ChannelConn {
    fn new(incoming: Receiver<Vec<u8>>, outgoing: Sender<Vec<u8>>) -> Self {
        Self { incoming, outgoing, pending: VecDeque::new() }
    }
}

impl Read for ChannelConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pending.is_empty() {
            match self.incoming.recv() {
                Ok(bytes) => self.pending.extend(bytes),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        for slot in &mut buf[..n] {
            *slot = self.pending.pop_front().unwrap_or(0);
        }
        Ok(n)
    }
}

impl Write for ChannelConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outgoing
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "9P peer closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Start `server` on an in-memory channel pair and connect a client.
pub fn loopback(server: ChatServer, uname: &str) -> ClientResult<(ChatClient, JoinHandle<()>)> {
    let (client_tx, server_rx) = channel::<Vec<u8>>();
    let (server_tx, client_rx) = channel::<Vec<u8>>();
    let handle = thread::Builder::new()
        .name(String::from("chat-rs-9p"))
        .spawn(move || {
            let mut server = server;
            let mut conn = ChannelConn::new(server_rx, server_tx);
            let _ = r9_9p::serve(&mut conn, &mut server);
        })
        .map_err(|err| format!("spawn chat server: {err}"))?;
    let conn = ChannelConn::new(client_rx, client_tx);
    let client = ChatClient::connect(Box::new(conn), uname)?;
    Ok((client, handle))
}
