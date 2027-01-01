//! A synchronous 9P2000 client over one stream: what `aux/9pcon` and the
//! other tools that speak 9P to a server drive (`Tversion` .. `Tclunk`, one
//! request at a time, each reply checked against its tag).

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read, Write};

use crate::ext::{decode_ext_msg, encode_ext_msg};
use crate::tlv::Exts;
use crate::{
    MAX_COMPOUND_OPS, Msg, NOFID, NOTAG, Qid, Stat, VERSION_EXTENDED, read_message,
    write_message,
};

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

/// Reply to one extended `Tcompound` script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompoundReply {
    /// Number of prefix operations completed.
    pub completed: u16,
    /// `Rcompound.status` (`0` is success).
    pub status: u16,
    /// Decoded per-operation result frames in order.
    pub results: Vec<Msg>,
    /// Extensions preserved on the outer `Rcompound` reply.
    pub exts: Exts,
}

/// A synchronous 9P2000 client.
pub struct Client<S: Read + Write> {
    stream: S,
    msize: u32,
    tag: u16,
    fids: BTreeSet<u32>,
    extended: bool,
    no_tag_zero: bool,
}

impl<S: Read + Write> Client<S> {
    /// A client with the default 16 KiB message size.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            msize: 16 * 1024 + 24,
            tag: 0,
            fids: BTreeSet::new(),
            extended: false,
            no_tag_zero: false,
        }
    }

    /// A client continuing an already authenticated 9P2000.aead session.
    ///
    /// The framing handshake negotiated `msize` and the dialect; this client
    /// sends no second `Tversion` and never uses tag 0 (reserved by
    /// 9P2000.aead for the bootstrap).
    pub fn from_session(stream: S, msize: u32) -> Self {
        Self {
            stream,
            msize: msize.max(256),
            tag: 1,
            fids: BTreeSet::new(),
            extended: false,
            no_tag_zero: true,
        }
    }

    /// Whether the local extended dialect was negotiated.
    pub fn is_extended(&self) -> bool {
        self.extended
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
        if self.extended || self.no_tag_zero {
            let tag = if self.tag == 0 || self.tag == NOTAG { 1 } else { self.tag };
            self.tag = tag.wrapping_add(1);
            if self.tag == 0 || self.tag == NOTAG {
                self.tag = 1;
            }
            return tag;
        }
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        if self.tag == NOTAG {
            self.tag = 0;
        }
        tag
    }

    /// The negotiated message size and dialect marker without sending a
    /// version request (for an already authenticated session).
    pub fn session_msize(&self) -> u32 {
        self.msize
    }

    fn call(&mut self, message: Msg) -> Result<Msg, Error> {
        self.call_ext(message, &Exts::default()).map(|(reply, _)| reply)
    }

    fn call_ext(&mut self, message: Msg, exts: &Exts) -> Result<(Msg, Exts), Error> {
        let bytes = if self.extended {
            encode_ext_msg(&message, exts)
                .ok_or_else(|| Error::Protocol(String::from("request cannot be encoded")))?
        } else {
            if exts.mask() != 0 || exts.skipped_advisory_mask != 0 {
                return Err(Error::Protocol(String::from(
                    "extensions require the extended dialect",
                )));
            }
            message
                .to_vec()
                .ok_or_else(|| Error::Protocol(String::from("request cannot be encoded")))?
        };
        write_message(&mut self.stream, &bytes)?;
        let reply = read_message(&mut self.stream, self.msize as usize)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::UnexpectedEof, "no reply")))?;
        let (reply, reply_exts) = if self.extended {
            let (reply, frame) = decode_ext_msg(&reply)
                .ok_or_else(|| Error::Protocol(String::from("reply cannot be decoded")))?;
            (reply, frame.exts.clone())
        } else {
            let length = reply.len();
            let (reply, took) = Msg::decode(&reply)
                .ok_or_else(|| Error::Protocol(String::from("reply cannot be decoded")))?;
            if took != length {
                return Err(Error::Protocol(String::from("trailing reply bytes")));
            }
            (reply, Exts::default())
        };
        if reply.tag() != message.tag() {
            return Err(Error::Protocol(String::from("tag mismatch")));
        }
        match reply {
            Msg::Rerror { ename, .. } => {
                Err(Error::Refused(String::from_utf8_lossy(&ename).into_owned()))
            }
            other => Ok((other, reply_exts)),
        }
    }

    /// Negotiate the version.
    pub fn version(&mut self, msize: u32, version: &str) -> Result<u32, Error> {
        self.extended = false;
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

    /// Negotiate the local extended dialect (`9P2000.aead-local`).
    pub fn version_extended(&mut self, msize: u32) -> Result<u32, Error> {
        self.extended = false;
        let reply = self.call(Msg::Tversion {
            tag: NOTAG,
            msize,
            version: VERSION_EXTENDED.to_vec(),
        })?;
        let Msg::Rversion { msize, version: accepted, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rversion")));
        };
        if accepted != VERSION_EXTENDED {
            return Err(Error::Protocol(String::from(
                "server does not speak the extended dialect",
            )));
        }
        self.msize = msize.max(256);
        self.extended = true;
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

    /// Write to a fid with explicit request extensions (operation ID).
    pub fn write_ext(
        &mut self,
        fid: u32,
        offset: i64,
        data: &[u8],
        exts: &Exts,
    ) -> Result<u32, Error> {
        let tag = self.next_tag();
        let (reply, _) = self.call_ext(
            Msg::Twrite { tag, fid, offset, data: data.to_vec() },
            exts,
        )?;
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

    /// Attach and return the reply extensions (volatility, capability).
    pub fn attach_ext(
        &mut self,
        fid: u32,
        uname: &str,
        aname: &str,
        exts: &Exts,
    ) -> Result<(Qid, Exts), Error> {
        let tag = self.next_tag();
        let (reply, reply_exts) = self.call_ext(
            Msg::Tattach {
                tag,
                fid,
                afid: NOFID,
                uname: uname.as_bytes().to_vec(),
                aname: aname.as_bytes().to_vec(),
            },
            exts,
        )?;
        let Msg::Rattach { qid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rattach")));
        };
        self.fids.insert(fid);
        Ok((qid, reply_exts))
    }

    /// Walk and return the reply extensions.
    pub fn walk_ext(
        &mut self,
        fid: u32,
        newfid: u32,
        names: &[&str],
        exts: &Exts,
    ) -> Result<(Vec<Qid>, Exts), Error> {
        let tag = self.next_tag();
        let (reply, reply_exts) = self.call_ext(
            Msg::Twalk {
                tag,
                fid,
                newfid,
                wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
            },
            exts,
        )?;
        let Msg::Rwalk { wqid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rwalk")));
        };
        if names.is_empty() || wqid.len() == names.len() {
            self.fids.insert(newfid);
        }
        Ok((wqid, reply_exts))
    }

    /// Open a fid with explicit request extensions and return reply extensions.
    pub fn open_ext(
        &mut self,
        fid: u32,
        mode: u8,
        exts: &Exts,
    ) -> Result<(Qid, Exts), Error> {
        let tag = self.next_tag();
        let (reply, reply_exts) = self.call_ext(Msg::Topen { tag, fid, mode }, exts)?;
        let Msg::Ropen { qid, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Ropen")));
        };
        Ok((qid, reply_exts))
    }

    /// Run one extended `Tcompound` script and return decoded results and
    /// outer reply extensions (OBIN echo, trailing-clunk volatility).
    pub fn compound(&mut self, ops: &[Msg], exts: &Exts) -> Result<CompoundReply, Error> {
        if ops.len() > MAX_COMPOUND_OPS {
            return Err(Error::Protocol(String::from("too many compound operations")));
        }
        let mut op_stream = Vec::new();
        for op in ops {
            if !op.kind().is_request() {
                return Err(Error::Protocol(String::from("compound op is not a request")));
            }
            let bytes =
                op.to_vec().ok_or_else(|| Error::Protocol(String::from("compound op cannot encode")))?;
            op_stream.extend_from_slice(&bytes);
        }
        let tag = self.next_tag();
        let (reply, reply_exts) = self.call_ext(
            Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            exts,
        )?;
        let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            return Err(Error::Protocol(String::from("expected Rcompound")));
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = Msg::decode(rest)
                .ok_or_else(|| Error::Protocol(String::from("compound result cannot decode")))?;
            if took == 0 || took > rest.len() {
                return Err(Error::Protocol(String::from("bad compound result length")));
            }
            results.push(message);
            rest = &rest[took..];
        }
        Ok(CompoundReply {
            completed: num_completed,
            status,
            results,
            exts: reply_exts,
        })
    }
}

fn stat_len(stat: &Stat) -> usize {
    stat.to_vec().map(|bytes| bytes.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::{COMPOUND_OK, Fid, Handler, OREAD, Result as ServeResult, serve};
    use crate::{FID_CURRENT, Stat, VolatilityClass};
    use std::net::{TcpListener, TcpStream};
    use std::thread::{self, JoinHandle};

    struct ProbeFs;

    fn root_qid() -> Qid {
        Qid::new(Qid::QTDIR, 0, 1)
    }

    impl Handler for ProbeFs {
        type Aux = ();

        fn attach(&mut self, fid: &mut Fid<()>, _uname: &[u8], _aname: &[u8]) -> ServeResult<Qid> {
            fid.qid = root_qid();
            Ok(fid.qid)
        }

        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> ServeResult<Qid> {
            match name {
                b"bin" => {
                    fid.qid = Qid::new(Qid::QTFILE, 0, 2);
                    Ok(fid.qid)
                }
                b"txt" => {
                    fid.qid = Qid::new(Qid::QTFILE, 0, 3);
                    Ok(fid.qid)
                }
                _ => Err(String::from("file does not exist")),
            }
        }

        fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> ServeResult<usize> {
            let data: &[u8] = match fid.qid.path {
                2 if fid.is_binary() => b"BIN!",
                2 => b"txt!",
                3 => b"TXT!",
                _ => b"",
            };
            let start = (offset.max(0) as usize).min(data.len());
            let n = (data.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&data[start..start + n]);
            Ok(n)
        }

        fn write(&mut self, _fid: &mut Fid<()>, _offset: i64, data: &[u8]) -> ServeResult<u32> {
            Ok(data.len() as u32)
        }

        fn stat(&mut self, fid: &Fid<()>) -> ServeResult<Stat> {
            Ok(Stat { qid: fid.qid, name: b"probe".to_vec(), ..Stat::default() })
        }

        fn volatility(&self, fid: &Fid<()>) -> VolatilityClass {
            match fid.qid.path {
                2 => VolatilityClass::Volatile,
                3 => VolatilityClass::Leased,
                _ => VolatilityClass::Immutable,
            }
        }
    }

    fn extended_client() -> (Client<TcpStream>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener");
        let addr = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepted stream");
            let mut fs = ProbeFs;
            let _ = serve(&mut stream, &mut fs);
        });
        let stream = TcpStream::connect(addr).expect("connect test server");
        let mut client = Client::new(stream);
        assert_eq!(client.version_extended(8192).expect("extended version"), 8192);
        (client, server)
    }

    fn probe_ops() -> Vec<Msg> {
        vec![
            Msg::Twalk {
                tag: 10,
                fid: 1,
                newfid: FID_CURRENT,
                wname: vec![b"bin".to_vec()],
            },
            Msg::Topen { tag: 11, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 12, fid: FID_CURRENT, offset: 0, count: 4 },
            Msg::Tclunk { tag: 13, fid: FID_CURRENT },
        ]
    }

    #[test]
    fn extended_client_open_ext_reports_volatility_and_obinary() {
        let (mut client, server) = extended_client();
        assert!(client.is_extended());
        let (root, attach_exts) =
            client.attach_ext(1, "glenda", "", &Exts::default()).expect("attach");
        assert_eq!(root.path, 1);
        assert_eq!(
            attach_exts.qid_volatility.expect("attach volatility").class(),
            Some(VolatilityClass::Immutable)
        );
        let (walked, walk_exts) =
            client.walk_ext(1, 2, &["bin"], &Exts::default()).expect("walk");
        assert_eq!(walked[0].path, 2);
        assert_eq!(
            walk_exts.qid_volatility.expect("walk volatility").class(),
            Some(VolatilityClass::Volatile)
        );
        let (opened, open_exts) = client
            .open_ext(2, OREAD, &Exts { obinary: true, ..Exts::default() })
            .expect("open binary");
        assert_eq!(opened.path, 2);
        assert!(open_exts.obinary);
        let volatility = open_exts.qid_volatility.expect("open volatility");
        assert_eq!(volatility.class(), Some(VolatilityClass::Volatile));
        assert_eq!(volatility.granted_mode, 1, "shared-read open mode");
        assert_eq!(client.read(2, 0, 4).expect("binary read"), b"BIN!");
        client.clunk(2).expect("clunk");
        drop(client);
        server.join().expect("server thread");
    }

    #[test]
    fn compound_client_carries_outer_obinary_volatility_and_ascii_control() {
        let (mut client, server) = extended_client();
        client.attach(1, "glenda", "").expect("attach");
        let ops = probe_ops();
        let binary = client
            .compound(
                &ops,
                &Exts { obinary: true, deadline: Some(1_000_000), ..Exts::default() },
            )
            .expect("binary compound");
        assert_eq!((binary.completed, binary.status), (4, COMPOUND_OK));
        assert_eq!(binary.results.len(), 4);
        assert!(matches!(&binary.results[2], Msg::Rread { data, .. } if data == b"BIN!"));
        assert!(binary.exts.obinary, "outer Rcompound echoes EXT_OBINARY");
        let volatility = binary.exts.qid_volatility.expect("trailing clunk keeps volatility");
        assert_eq!(volatility.class(), Some(VolatilityClass::Volatile));
        assert_eq!(volatility.granted_mode, 0);

        let ascii = client.compound(&ops, &Exts::default()).expect("ASCII control compound");
        assert_eq!((ascii.completed, ascii.status), (4, COMPOUND_OK));
        assert!(matches!(&ascii.results[2], Msg::Rread { data, .. } if data == b"txt!"));
        assert!(!ascii.exts.obinary, "default compound open stays ASCII");
        assert_eq!(
            ascii.exts.qid_volatility.expect("ASCII read still reports volatility").class(),
            Some(VolatilityClass::Volatile)
        );
        drop(client);
        server.join().expect("server thread");
    }

    #[test]
    fn classic_client_refuses_extension_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener");
        let addr = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepted stream");
            let mut fs = ProbeFs;
            let _ = serve(&mut stream, &mut fs);
        });
        let stream = TcpStream::connect(addr).expect("connect");
        let mut client = Client::new(stream);
        client.version(8192, "9P2000").expect("classic version");
        client.attach(1, "glenda", "").expect("attach");
        client.walk(1, 2, &["txt"]).expect("walk");
        let err = client
            .open_ext(2, OREAD, &Exts { obinary: true, ..Exts::default() })
            .expect_err("classic client refuses extensions");
        assert!(format!("{err}").contains("extended dialect"));
        client.clunk(2).expect("clunk");
        drop(client);
        server.join().expect("server thread");
    }
    #[test]
    fn authenticated_session_client_skips_version_and_never_uses_tag_zero() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener");
        let addr = listener.local_addr().expect("listener address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepted stream");
            let mut fs = ProbeFs;
            let _ = serve(&mut stream, &mut fs);
        });
        let stream = TcpStream::connect(addr).expect("connect test server");
        let mut client = Client::from_session(stream, 8192);
        assert_eq!(client.session_msize(), 8192);
        assert!(!client.is_extended());
        let qid = client.attach(1, "native:1001", "").expect("sealed-style attach");
        assert!(qid.is_dir());
        let qids = client.walk(1, 2, &["txt"]).expect("walk");
        assert_eq!(qids.len(), 1);
        client.open(2, OREAD).expect("open");
        assert_eq!(client.read(2, 0, 64).expect("read"), b"TXT!");
        let stat = client.stat(2).expect("stat");
        assert_eq!(stat.name, b"probe");
        client.clunk(2).expect("clunk");
        drop(client);
        server.join().expect("server thread");
    }

}
