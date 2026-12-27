//! `aux/9pcon`: an interactive 9P2000 debugger and client over
//! [`r9_9p`]; the client the other 9P tools share is `r9_9p::client`.

use std::io::{self, BufRead, Read, Write};

use crypto::mac::blake3_hash;
use r9_9p::{Handler, Msg, Server};

pub use r9_9p::client::{Client, Error};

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
        let was_extended = self.server.is_extended();
        let (message, _request_exts, took) = if was_extended {
            let Some(head) = buf.get(..4) else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "short 9P message"));
            };
            let size = u32::from_le_bytes(head.try_into().expect("4")) as usize;
            if size < 4 || size > buf.len() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P message"));
            }
            let Some((message, frame)) = r9_9p::decode_ext_msg(&buf[..size]) else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P message"));
            };
            (message, frame.exts, size)
        } else {
            let Some((message, took)) = Msg::decode(buf) else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P message"));
            };
            (message, r9_9p::Exts::default(), took)
        };
        let (reply, reply_exts) = self.server.handle_extended(message, &mut self.handler);
        let now_extended = self.server.is_extended();
        let bytes = if !was_extended && now_extended && matches!(reply, Msg::Rversion { .. }) {
            reply.to_vec()
        } else if now_extended {
            r9_9p::encode_ext_msg(&reply, &reply_exts)
        } else {
            reply.to_vec()
        }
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
    current: Option<u32>,
    next_fid: u32,
    log: Vec<String>,
    authenticated: bool,
    negotiated_msize: u32,
    had_error: bool,
}

impl<S: Read + Write> NinepCon<S> {
    /// A console over a stream.
    pub fn new(stream: S) -> Self {
        Self {
            client: Client::new(stream),
            current: Some(0),
            next_fid: 1,
            log: Vec::new(),
            authenticated: false,
            negotiated_msize: 16 * 1024 + 24,
            had_error: false,
        }
    }

    /// A console over an already authenticated `9P2000.aead` stream.  The
    /// bootstrap negotiated `msize`; `version` reports it and never sends a
    /// second `Tversion`.
    pub fn new_authenticated(stream: S, msize: u32) -> Self {
        Self {
            client: Client::from_session(stream, msize),
            current: None,
            next_fid: 1,
            log: Vec::new(),
            authenticated: true,
            negotiated_msize: msize,
            had_error: false,
        }
    }

    /// The client.
    pub fn client(&mut self) -> &mut Client<S> {
        &mut self.client
    }

    /// The output so far.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// Whether any command failed.
    pub fn had_error(&self) -> bool {
        self.had_error
    }

    fn error(&mut self, out: &mut Vec<String>, error: impl std::fmt::Display) {
        self.had_error = true;
        out.push(format!("error: {error}"));
    }

    fn current(&mut self, out: &mut Vec<String>) -> Option<u32> {
        match self.current {
            Some(fid) => Some(fid),
            None => {
                self.error(out, "no current fid");
                None
            }
        }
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
                if self.authenticated {
                    out.push(format!("9P2000.aead msize {}", self.negotiated_msize));
                } else {
                    let msize = rest.parse().unwrap_or(16 * 1024 + 24);
                    match self.client.version(msize, "9P2000") {
                        Ok(msize) => out.push(format!("9P2000 msize {msize}")),
                        Err(error) => self.error(&mut out, error),
                    }
                }
            }
            "attach" | "A" => {
                let mut fields = rest.split_whitespace();
                let uname = fields.next().unwrap_or("glenda");
                let aname = fields.next().unwrap_or("");
                let fid = self.alloc();
                match self.client.attach(fid, uname, aname) {
                    Ok(qid) => {
                        self.current = Some(fid);
                        out.push(format!("attached fid {fid} qid {qid:?}"));
                    }
                    Err(error) => self.error(&mut out, error),
                }
            }
            "walk" | "W" => {
                let Some(fid_from) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                let names: Vec<&str> = rest.split_whitespace().collect();
                let fid = self.alloc();
                match self.client.walk(fid_from, fid, &names) {
                    Ok(qids) => {
                        if qids.len() == names.len() {
                            self.current = Some(fid);
                        } else {
                            self.current = None;
                            self.had_error = true;
                        }
                        out.push(format!("walk {qids:?}"));
                    }
                    Err(error) => {
                        self.current = None;
                        self.error(&mut out, error);
                    }
                }
            }
            "open" | "O" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                let mode = parse_mode(rest);
                match self.client.open(fid, mode) {
                    Ok(qid) => out.push(format!("open qid {qid:?} mode {mode}")),
                    Err(error) => self.error(&mut out, error),
                }
            }
            "read" | "R" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                let count = rest.parse().unwrap_or(4096);
                match self.client.read(fid, 0, count) {
                    Ok(data) => out.push(format!("read {} bytes", data.len())),
                    Err(error) => self.error(&mut out, error),
                }
            }
            "readhash" | "H" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                let count = rest.parse().unwrap_or(4096);
                match self.client.read(fid, 0, count) {
                    Ok(data) => {
                        let digest = blake3_hash(&data);
                        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                        out.push(format!("read {} bytes blake3 {hex}", data.len()));
                    }
                    Err(error) => self.error(&mut out, error),
                }
            }
            "write" | "X" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                let bytes = parse_bytes(rest);
                match self.client.write(fid, 0, &bytes) {
                    Ok(count) => out.push(format!("wrote {count} bytes")),
                    Err(error) => self.error(&mut out, error),
                }
            }
            "stat" | "S" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                match self.client.stat(fid) {
                    Ok(stat) => out.push(format!(
                        "stat {} mode {:o} length {}",
                        String::from_utf8_lossy(&stat.name),
                        stat.mode,
                        stat.length
                    )),
                    Err(error) => self.error(&mut out, error),
                }
            }
            "clunk" | "C" => {
                let Some(fid) = self.current(&mut out) else {
                    self.log.extend(out.clone());
                    return out;
                };
                match self.client.clunk(fid) {
                    Ok(()) => {
                        out.push(format!("clunked {fid}"));
                        self.current = None;
                    }
                    Err(error) => self.error(&mut out, error),
                }
            }
            "quit" | "q" => out.push(String::from("quit")),
            "?" | "help" => out.extend([
                String::from("version [msize]"),
                String::from("attach [user] [aname]"),
                String::from("walk name ..."),
                String::from("open [r|w|rw]"),
                String::from("read [count]"),
                String::from("readhash [count]"),
                String::from("write text"),
                String::from("stat"),
                String::from("clunk"),
                String::from("quit"),
            ]),
            other => {
                self.had_error = true;
                out.push(format!("unknown command {other}"));
            }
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
    use r9_9p::{Fid, Qid, Result as P9Result, Stat};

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

    #[test]
    fn loopback_serves_classic_fallback_and_extended_frames() {
        use r9_9p::{
            Exts, FID_CURRENT, NOFID, NOTAG, VERSION, VERSION_EXTENDED, VolatilityClass,
            decode_ext_msg, encode_ext_msg, read_message, write_message,
        };

        let mut classic = Loopback::new(TestFs { file: b"classic".to_vec() });
        let version = Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() };
        write_message(&mut classic, &version.to_vec().unwrap()).unwrap();
        let bytes = read_message(&mut classic, 8192).unwrap().unwrap();
        let (rv, took) = Msg::decode(&bytes).unwrap();
        assert_eq!(took, bytes.len());
        assert_eq!(rv, Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() });
        let compound =
            Msg::Tcompound { tag: 1, num_ops: 0, op_stream: Vec::new() }.to_vec().unwrap();
        write_message(&mut classic, &compound).unwrap();
        let bytes = read_message(&mut classic, 8192).unwrap().unwrap();
        assert!(matches!(Msg::decode(&bytes).unwrap().0, Msg::Rerror { tag: 1, .. }));

        let mut extended = Loopback::new(TestFs { file: b"extended".to_vec() });
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        write_message(&mut extended, &version.to_vec().unwrap()).unwrap();
        let bytes = read_message(&mut extended, 8192).unwrap().unwrap();
        let (rv, _) = Msg::decode(&bytes).unwrap();
        assert_eq!(
            rv,
            Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() }
        );
        let attach = Msg::Tattach {
            tag: 2,
            fid: 0,
            afid: NOFID,
            uname: b"u".to_vec(),
            aname: Vec::new(),
        };
        let frame = encode_ext_msg(&attach, &Exts::default()).unwrap();
        write_message(&mut extended, &frame).unwrap();
        let bytes = read_message(&mut extended, 8192).unwrap().unwrap();
        let (reply, frame) = decode_ext_msg(&bytes).unwrap();
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(frame.exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        let mut op_stream = Vec::new();
        for op in [
            Msg::Twalk {
                tag: 10,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"hello".to_vec()],
            },
            Msg::Tstat { tag: 11, fid: FID_CURRENT },
            Msg::Tclunk { tag: 12, fid: FID_CURRENT },
        ] {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let compound = encode_ext_msg(
            &Msg::Tcompound { tag: 3, num_ops: 3, op_stream },
            &Exts::default(),
        )
        .unwrap();
        write_message(&mut extended, &compound).unwrap();
        let bytes = read_message(&mut extended, 8192).unwrap().unwrap();
        let (reply, _) = decode_ext_msg(&bytes).unwrap();
        assert!(matches!(
            reply,
            Msg::Rcompound { num_completed: 3, status: 0, .. }
        ));
    }
    #[test]
    fn authenticated_console_reports_negotiated_msize_and_hashes_without_payload() {
        let body = b"Confidential_AB_Payload_9481";
        let stream = Loopback::new(TestFs { file: body.to_vec() });
        let mut console = NinepCon::new_authenticated(stream, 8192);
        let out = console.execute("version");
        assert_eq!(out, vec!["9P2000.aead msize 8192".to_string()]);
        assert!(!console.had_error());
        console.execute("attach native:1001");
        console.execute("walk hello");
        console.execute("open r");
        let out = console.execute("readhash 512");
        let digest = blake3_hash(body);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(out, vec![format!("read {} bytes blake3 {hex}", body.len())]);
        assert!(!out[0].contains("Confidential"));
        assert!(!console.had_error());
        assert!(console.execute("walk missing")[0].starts_with("error:"));
        assert!(console.had_error());
        let out = console.execute("open r");
        assert_eq!(out[0], "error: no current fid");
    }

}

#[cfg(test)]
mod auth_console_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Recorder(Arc<Mutex<Vec<u8>>>);

    impl Read for Recorder {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn authenticated_version_is_local_and_sends_no_second_tversion() {
        let wire = Arc::new(Mutex::new(Vec::new()));
        let mut console = NinepCon::new_authenticated(Recorder(wire.clone()), 8192);
        let out = console.execute("version");
        assert_eq!(out, vec!["9P2000.aead msize 8192".to_string()]);
        assert!(wire.lock().unwrap().is_empty(), "version must not write a clear Tversion");
        assert!(!console.had_error());
    }
}
