//! `aux/9pcon`: an interactive 9P2000 debugger and client over
//! [`r9_9p`], plus the shared client used by the other 9P tools.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, BufRead, Read, Write};

use r9_9p::{Handler, Msg, NOTAG, Qid, Server, Stat, read_message, write_message};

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
            afid: r9_9p::NOFID,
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

/// A 9P server in memory, for `9pcon` tests and scripted sessions.
pub struct Loopback<H: Handler> {
    server: Server<H>,
    handler: H,
    output: Vec<u8>,
    at: usize,
}

impl<H: Handler> Loopback<H> {
    /// A loopback around a handler.
    pub fn new(handler: H) -> Self {
        Self { server: Server::new(), handler, output: Vec::new(), at: 0 }
    }

    /// The handler.
    pub fn handler(&self) -> &H {
        &self.handler
    }

    /// The handler, mutably.
    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }
}

impl<H: Handler> Read for Loopback<H> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.output.len() {
            return Ok(0);
        }
        let count = (self.output.len() - self.at).min(buf.len());
        buf[..count].copy_from_slice(&self.output[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

impl<H: Handler> Write for Loopback<H> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some((message, took)) = Msg::decode(buf) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P message"));
        };
        let reply = self.server.handle(message, &mut self.handler);
        let bytes = reply
            .to_vec()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "reply cannot be encoded"))?;
        self.output.clear();
        self.at = 0;
        self.output.extend_from_slice(&bytes);
        Ok(took)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The `9pcon` command interpreter.
pub struct NinepCon<S: Read + Write> {
    client: Client<S>,
    current: u32,
    next_fid: u32,
    log: Vec<String>,
}

impl<S: Read + Write> NinepCon<S> {
    /// A console over a stream.
    pub fn new(stream: S) -> Self {
        Self { client: Client::new(stream), current: 0, next_fid: 1, log: Vec::new() }
    }

    /// The client.
    pub fn client(&mut self) -> &mut Client<S> {
        &mut self.client
    }

    /// The output so far.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// Execute one command line and answer the lines to print.
    pub fn execute(&mut self, line: &str) -> Vec<String> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Vec::new();
        }
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (line, ""),
        };
        let mut out = Vec::new();
        match verb {
            "version" | "V" => {
                let msize = rest.parse().unwrap_or(16 * 1024 + 24);
                match self.client.version(msize, "9P2000") {
                    Ok(msize) => out.push(format!("9P2000 msize {msize}")),
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "attach" | "A" => {
                let mut fields = rest.split_whitespace();
                let uname = fields.next().unwrap_or("glenda");
                let aname = fields.next().unwrap_or("");
                let fid = self.alloc();
                match self.client.attach(fid, uname, aname) {
                    Ok(qid) => {
                        self.current = fid;
                        out.push(format!("attached fid {fid} qid {qid:?}"));
                    }
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "walk" | "W" => {
                let names: Vec<&str> = rest.split_whitespace().collect();
                let fid = self.alloc();
                match self.client.walk(self.current, fid, &names) {
                    Ok(qids) => {
                        if qids.len() == names.len() {
                            self.current = fid;
                        }
                        out.push(format!("walk {qids:?}"));
                    }
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "open" | "O" => {
                let mode = parse_mode(rest);
                match self.client.open(self.current, mode) {
                    Ok(qid) => out.push(format!("open qid {qid:?} mode {mode}")),
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "read" | "R" => {
                let count = rest.parse().unwrap_or(4096);
                match self.client.read(self.current, 0, count) {
                    Ok(data) => out.push(format!("read {} bytes", data.len())),
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "write" | "X" => {
                let bytes = parse_bytes(rest);
                match self.client.write(self.current, 0, &bytes) {
                    Ok(count) => out.push(format!("wrote {count} bytes")),
                    Err(error) => out.push(format!("error: {error}")),
                }
            }
            "stat" | "S" => match self.client.stat(self.current) {
                Ok(stat) => out.push(format!(
                    "stat {} mode {:o} length {}",
                    String::from_utf8_lossy(&stat.name),
                    stat.mode,
                    stat.length
                )),
                Err(error) => out.push(format!("error: {error}")),
            },
            "clunk" | "C" => match self.client.clunk(self.current) {
                Ok(()) => {
                    out.push(format!("clunked {}", self.current));
                    self.current = 0;
                }
                Err(error) => out.push(format!("error: {error}")),
            },
            "quit" | "q" => out.push(String::from("quit")),
            "?" | "help" => out.extend([
                String::from("version [msize]"),
                String::from("attach [user] [aname]"),
                String::from("walk name ..."),
                String::from("open [r|w|rw]"),
                String::from("read [count]"),
                String::from("write text"),
                String::from("stat"),
                String::from("clunk"),
                String::from("quit"),
            ]),
            other => out.push(format!("unknown command {other}")),
        }
        self.log.extend(out.clone());
        out
    }

    fn alloc(&mut self) -> u32 {
        let fid = self.next_fid;
        self.next_fid = self.next_fid.wrapping_add(1).max(1);
        fid
    }
}

fn parse_mode(text: &str) -> u8 {
    match text {
        "w" | "write" => r9_9p::OWRITE,
        "rw" | "rdwr" => r9_9p::ORDWR,
        _ => r9_9p::OREAD,
    }
}

fn parse_bytes(text: &str) -> Vec<u8> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x") {
        let mut out = Vec::new();
        let mut chars = hex.chars();
        while let (Some(high), Some(low)) = (chars.next(), chars.next()) {
            if let (Some(high), Some(low)) = (high.to_digit(16), low.to_digit(16)) {
                out.push((high * 16 + low) as u8);
            }
        }
        out
    } else {
        text.as_bytes().to_vec()
    }
}

/// Run the console over standard input and output.
pub fn serve_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let mut console = NinepCon::new(Stdio);
    for line in stdin.lock().lines() {
        let line = line?;
        for reply in console.execute(&line) {
            println!("{reply}");
        }
        if line.trim() == "quit" || line.trim() == "q" {
            break;
        }
    }
    Ok(())
}

/// Standard input and output as a 9P connection (used by `/srv`-like
/// invocations).
pub struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Fid, Result as P9Result};

    struct TestFs {
        file: Vec<u8>,
    }

    impl Handler for TestFs {
        type Aux = u32;

        fn attach(&mut self, fid: &mut Fid<u32>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
            fid.aux = Some(1);
            Ok(Qid::new(Qid::QTDIR, 0, 1))
        }

        fn clone(&mut self, from: &Fid<u32>, to: &mut Fid<u32>) -> P9Result<()> {
            to.aux = from.aux;
            Ok(())
        }

        fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> P9Result<Qid> {
            if name == b"hello" {
                fid.aux = Some(2);
                Ok(Qid::new(Qid::QTFILE, 0, 2))
            } else {
                Err(String::from("no such file"))
            }
        }

        fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
            let offset = usize::try_from(offset).unwrap_or(0);
            let data = if fid.aux == Some(2) { self.file.as_slice() } else { &[] };
            if offset >= data.len() {
                return Ok(0);
            }
            let count = (data.len() - offset).min(buf.len());
            buf[..count].copy_from_slice(&data[offset..offset + count]);
            Ok(count)
        }

        fn write(&mut self, _fid: &mut Fid<u32>, _offset: i64, _data: &[u8]) -> P9Result<u32> {
            Err(String::from("read only"))
        }

        fn stat(&mut self, fid: &Fid<u32>) -> P9Result<Stat> {
            let file = fid.aux == Some(2);
            Ok(Stat {
                qid: Qid::new(
                    if file { Qid::QTFILE } else { Qid::QTDIR },
                    0,
                    fid.aux.unwrap_or(1) as u64,
                ),
                mode: if file { 0o644 } else { r9_9p::DMDIR | 0o755 },
                length: if file { self.file.len() as i64 } else { 0 },
                name: if file { b"hello".to_vec() } else { b"root".to_vec() },
                ..Stat::default()
            })
        }
    }

    #[test]
    fn client_walks_opens_reads_and_stats_a_live_server() {
        let stream = Loopback::new(TestFs { file: b"hello from 9P\n".to_vec() });
        let mut client = Client::new(stream);
        assert_eq!(client.version(8192, "9P2000").unwrap(), 8192);
        let qid = client.attach(0, "glenda", "").unwrap();
        assert!(qid.is_dir());
        let wqid = client.walk(0, 1, &["hello"]).unwrap();
        assert_eq!(wqid.len(), 1);
        client.open(1, r9_9p::OREAD).unwrap();
        let data = client.read(1, 0, 4096).unwrap();
        assert_eq!(data, b"hello from 9P\n");
        let stat = client.stat(1).unwrap();
        assert_eq!(stat.name, b"hello");
        assert_eq!(stat.length, 14);
        client.clunk(1).unwrap();
        assert!(!client.fids().contains(&1));
        assert!(client.walk(0, 2, &["missing"]).is_err());
    }

    #[test]
    fn console_commands_drive_the_session() {
        let stream = Loopback::new(TestFs { file: b"console body".to_vec() });
        let mut console = NinepCon::new(stream);
        let out = console.execute("version 8192");
        assert!(out[0].contains("9P2000"));
        console.execute("attach glenda");
        let out = console.execute("walk hello");
        assert!(out[0].starts_with("walk"));
        let out = console.execute("open rw");
        assert!(out[0].starts_with("open"));
        let out = console.execute("read 100");
        assert_eq!(out[0], "read 12 bytes");
        let out = console.execute("stat");
        assert!(out[0].contains("hello"));
        let out = console.execute("write 0x414243");
        assert!(out[0].contains("read only"));
        let out = console.execute("clunk");
        assert!(out[0].starts_with("clunked"));
        assert!(!console.execute("frob").is_empty());
        assert!(console.log().len() > 5);
    }

    #[test]
    fn errors_and_modes_are_handled() {
        assert_eq!(parse_mode("w"), r9_9p::OWRITE);
        assert_eq!(parse_mode("rw"), r9_9p::ORDWR);
        assert_eq!(parse_bytes("0x4142"), b"AB");
        assert_eq!(parse_bytes("text"), b"text");
        let stream = Loopback::new(TestFs { file: Vec::new() });
        let mut client = Client::new(stream);
        assert!(client.attach(0, "glenda", "").is_ok());
        assert!(matches!(client.open(9, 0), Err(Error::Protocol(_)) | Err(Error::Refused(_))));
    }
}
