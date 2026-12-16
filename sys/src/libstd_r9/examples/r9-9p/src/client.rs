//! A synchronous 9P2000 client over one stream: what `aux/9pcon` and the
//! other tools that speak 9P to a server drive (`Tversion` .. `Tclunk`, one
//! request at a time, each reply checked against its tag).

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read, Write};

use crate::{Msg, NOFID, NOTAG, Qid, Stat, read_message, write_message};

/// A 9P client failure.
#[derive(Debug)]
pub enum Error {
    /// The connection failed.
    Io(io::Error),
    /// The server refused the request.
    Refused(String),
    /// The reply did not match the request.
    Protocol(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "i/o: {error}"),
            Self::Refused(words) => write!(f, "{words}"),
            Self::Protocol(words) => write!(f, "protocol: {words}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A synchronous 9P2000 client.
pub struct Client<S: Read + Write> {
    stream: S,
    msize: u32,
    tag: u16,
    fids: BTreeSet<u32>,
}

impl<S: Read + Write> Client<S> {
    /// A client with the default 16 KiB message size.
    pub fn new(stream: S) -> Self {
        Self { stream, msize: 16 * 1024 + 24, tag: 0, fids: BTreeSet::new() }
    }

    /// The negotiated message size.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// The open fids.
    pub fn fids(&self) -> &BTreeSet<u32> {
        &self.fids
    }

    fn next_tag(&mut self) -> u16 {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        if self.tag == NOTAG {
            self.tag = 0;
        }
        tag
    }

    fn call(&mut self, message: Msg) -> Result<Msg, Error> {
        let bytes = message
            .to_vec()
            .ok_or_else(|| Error::Protocol(String::from("request cannot be encoded")))?;
        write_message(&mut self.stream, &bytes)?;
        let reply = read_message(&mut self.stream, self.msize as usize)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::UnexpectedEof, "no reply")))?;
        let length = reply.len();
        let (reply, took) = Msg::decode(&reply)
            .ok_or_else(|| Error::Protocol(String::from("reply cannot be decoded")))?;
        if took != length {
            return Err(Error::Protocol(String::from("trailing reply bytes")));
        }
        if reply.tag() != message.tag() {
            return Err(Error::Protocol(String::from("tag mismatch")));
        }
        match reply {
            Msg::Rerror { ename, .. } => {
                Err(Error::Refused(String::from_utf8_lossy(&ename).into_owned()))
            }
            other => Ok(other),
        }
    }

    /// Negotiate the version.
    pub fn version(&mut self, msize: u32, version: &str) -> Result<u32, Error> {
        let reply =
            self.call(Msg::Tversion { tag: NOTAG, msize, version: version.as_bytes().to_vec() })?;
        let Msg::Rversion { msize, version: accepted, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rversion")));
        };
        if accepted != b"9P2000" {
            return Err(Error::Protocol(String::from("server does not speak 9P2000")));
        }
        self.msize = msize.max(256);
        Ok(msize)
    }

    /// Attach a fid.
    pub fn attach(&mut self, fid: u32, uname: &str, aname: &str) -> Result<Qid, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: aname.as_bytes().to_vec(),
        })?;
        let Msg::Rattach { qid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rattach")));
        };
        self.fids.insert(fid);
        Ok(qid)
    }

    /// Walk from a fid.
    pub fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Result<Vec<Qid>, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Twalk {
            tag,
            fid,
            newfid,
            wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
        })?;
        let Msg::Rwalk { wqid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rwalk")));
        };
        if names.is_empty() || wqid.len() == names.len() {
            self.fids.insert(newfid);
        }
        Ok(wqid)
    }

    /// Open a fid.
    pub fn open(&mut self, fid: u32, mode: u8) -> Result<Qid, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Topen { tag, fid, mode })?;
        let Msg::Ropen { qid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Ropen")));
        };
        Ok(qid)
    }

    /// Read from a fid.
    pub fn read(&mut self, fid: u32, offset: i64, count: u32) -> Result<Vec<u8>, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Tread { tag, fid, offset, count })?;
        let Msg::Rread { data, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rread")));
        };
        Ok(data)
    }

    /// Write to a fid.
    pub fn write(&mut self, fid: u32, offset: i64, data: &[u8]) -> Result<u32, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Twrite { tag, fid, offset, data: data.to_vec() })?;
        let Msg::Rwrite { count, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rwrite")));
        };
        Ok(count)
    }

    /// Stat a fid.
    pub fn stat(&mut self, fid: u32) -> Result<Stat, Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Tstat { tag, fid })?;
        let Msg::Rstat { stat, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rstat")));
        };
        let (stat, took) =
            Stat::decode(&stat).ok_or_else(|| Error::Protocol(String::from("bad Stat")))?;
        if took != stat_len(&stat) {
            return Err(Error::Protocol(String::from("short Stat")));
        }
        Ok(stat)
    }

    /// Clunk a fid.
    pub fn clunk(&mut self, fid: u32) -> Result<(), Error> {
        let tag = self.next_tag();
        let reply = self.call(Msg::Tclunk { tag, fid })?;
        if !matches!(reply, Msg::Rclunk { .. }) {
            return Err(Error::Protocol(String::from("expected Rclunk")));
        }
        self.fids.remove(&fid);
        Ok(())
    }
}

fn stat_len(stat: &Stat) -> usize {
    stat.to_vec().map(|bytes| bytes.len()).unwrap_or(0)
}
