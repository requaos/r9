//! `aux/olefs`: a reader for OLE2 compound documents (the `.doc`,
//! `.xls` and `.ppt` container) and a read-only 9P view of their streams.
//!
//! [`cfb`] does the FAT/mini-FAT/directory work; this module walks the
//! resulting tree into a path-keyed map and serves it over 9P.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

/// The compound-file magic.
pub const MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

/// A parsed compound file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OleFile {
    /// Streams by their slash-separated path.
    pub streams: BTreeMap<String, Vec<u8>>,
}

impl OleFile {
    /// Parse a compound file.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 512 || bytes[..8] != MAGIC {
            return Err(String::from("not an OLE compound file"));
        }
        let mut compound = cfb::CompoundFile::open(Cursor::new(bytes))
            .map_err(|error| format!("compound file: {error}"))?;
        let paths: Vec<PathBuf> = compound
            .walk()
            .filter(|entry| entry.is_stream())
            .map(|entry| entry.path().to_path_buf())
            .collect();
        let mut file = OleFile::default();
        for path in paths {
            let data = {
                let mut stream = compound
                    .open_stream(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                let mut data = Vec::new();
                stream
                    .read_to_end(&mut data)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                data
            };
            let key = path.to_string_lossy().trim_start_matches('/').to_owned();
            file.streams.insert(key, data);
        }
        Ok(file)
    }
}

/// A read-only 9P view of a compound file's streams.
#[derive(Clone, Debug)]
pub struct OleFs {
    /// The streams.
    pub file: OleFile,
}

impl OleFs {
    /// A filesystem.
    pub fn new(file: OleFile) -> Self {
        Self { file }
    }

    /// Parse and serve a file's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        Ok(Self::new(OleFile::parse(bytes)?))
    }

    fn qid(&self, name: &str) -> Qid {
        if name == "/" {
            Qid::new(Qid::QTDIR, 0, 1)
        } else {
            Qid::new(Qid::QTFILE, 0, 2 + hash(name))
        }
    }

    fn stat_of(&self, name: &str) -> Stat {
        let file = name != "/";
        Stat {
            qid: self.qid(name),
            mode: if file { 0o444 } else { DMDIR | 0o555 },
            length: self.file.streams.get(name).map(|data| data.len() as i64).unwrap_or(0),
            name: if file { name.as_bytes().to_vec() } else { b"/".to_vec() },
            uid: b"ole".to_vec(),
            gid: b"ole".to_vec(),
            muid: b"ole".to_vec(),
            ..Stat::default()
        }
    }
}

fn hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash & 0xffff
}

impl Handler for OleFs {
    type Aux = String;

    fn name(&self) -> &str {
        "olefs"
    }

    fn attach(&mut self, fid: &mut Fid<String>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(String::from("/"));
        Ok(self.qid("/"))
    }

    fn clone(&mut self, from: &Fid<String>, to: &mut Fid<String>) -> P9Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<String>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name).into_owned();
        if name == ".." {
            fid.aux = Some(String::from("/"));
            return Ok(self.qid("/"));
        }
        let path = match fid.aux.as_deref() {
            Some("/") | None => name,
            Some(prefix) => format!("{prefix}/{name}"),
        };
        if self.file.streams.contains_key(&path) {
            fid.aux = Some(path.clone());
            return Ok(self.qid(&path));
        }
        // A storage directory is implicit when a stream has the prefix.
        let prefix = format!("{path}/");
        if self.file.streams.keys().any(|name| name.starts_with(&prefix)) {
            fid.aux = Some(path.clone());
            return Ok(Qid::new(Qid::QTDIR, 0, 2 + hash(&path)));
        }
        Err(format!("no such stream: {path}"))
    }

    fn read(&mut self, fid: &mut Fid<String>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let name = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        let data = if name == "/" {
            let mut all = Vec::new();
            for stream in self.file.streams.keys() {
                if let Some(record) = self.stat_of(stream).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.file.streams.get(&name).cloned().unwrap_or_default()
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, _fid: &mut Fid<String>, _offset: i64, _data: &[u8]) -> P9Result<u32> {
        Err(String::from("read-only compound file"))
    }

    fn stat(&mut self, fid: &Fid<String>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.as_deref().unwrap_or("/")))
    }

    fn volatility(&self, _fid: &Fid<String>) -> VolatilityClass {
        VolatilityClass::Immutable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn compound() -> Vec<u8> {
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound.create_storage("/Docs").unwrap();
        compound.create_storage("/Docs/Embedded").unwrap();
        {
            let mut stream = compound.create_stream("/Docs/Embedded/hello").unwrap();
            stream.write_all(b"hello").unwrap();
        }
        {
            let mut stream = compound.create_stream("/Docs/notes.txt").unwrap();
            stream.write_all(b"notes text\n").unwrap();
        }
        {
            let mut stream = compound.create_stream("/Big").unwrap();
            stream.write_all(&[0xa5; 5000]).unwrap();
        }
        compound.flush().unwrap();
        compound.into_inner().into_inner()
    }

    #[test]
    fn compound_files_list_and_read_streams() {
        let file = OleFile::parse(&compound()).unwrap();
        assert_eq!(file.streams["Docs/Embedded/hello"], b"hello");
        assert_eq!(file.streams["Docs/notes.txt"], b"notes text\n");
        assert_eq!(file.streams["Big"], [0xa5; 5000]);
    }

    #[test]
    fn malformed_files_are_refused() {
        assert!(OleFile::parse(b"short").is_err());
        let mut bytes = compound();
        bytes[0] = 0;
        assert!(OleFile::parse(&bytes).is_err());
        assert!(OleFile::parse(&[0u8; 1024]).is_err());
    }

    fn compound_result(
        server: &mut r9_9p::Server<OleFs>,
        fs: &mut OleFs,
        tag: u16,
        ops: &[r9_9p::Msg],
    ) -> (u16, u16, Vec<r9_9p::Msg>) {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let (reply, _) = server.handle_extended(
            r9_9p::Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            fs,
        );
        let r9_9p::Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            panic!("expected Rcompound, got {reply:?}");
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = r9_9p::Msg::decode(rest).unwrap();
            results.push(message);
            rest = &rest[took..];
        }
        (num_completed, status, results)
    }

    #[test]
    fn extended_compound_and_immutable_volatility() {
        use r9_9p::{
            FID_CURRENT, Msg, NOFID, NOTAG, OREAD, Server, VERSION_EXTENDED,
        };
        let mut fs = OleFs::parse(&compound()).unwrap();
        let mut server = Server::new();
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        let (reply, _) = server.handle_extended(version, &mut fs);
        assert!(
            matches!(reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED)
        );
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"u".to_vec(),
            aname: Vec::new(),
        };
        let (reply, exts) = server.handle_extended(attach, &mut fs);
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Immutable));

        let walk = Msg::Twalk {
            tag: 2,
            fid: 0,
            newfid: 1,
            wname: vec![b"Docs".to_vec(), b"notes.txt".to_vec()],
        };
        let (reply, exts) = server.handle_extended(walk, &mut fs);
        assert!(matches!(reply, Msg::Rwalk { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Immutable));
        let (reply, exts) =
            server.handle_extended(Msg::Topen { tag: 3, fid: 1, mode: OREAD }, &mut fs);
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Immutable));
        assert!(exts.stream_prio.is_none());

        let ops = [
            Msg::Twalk {
                tag: 20,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"Docs".to_vec(), b"Embedded".to_vec(), b"hello".to_vec()],
            },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Tclunk { tag: 22, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 23, &ops);
        assert_eq!((completed, status), (3, r9_9p::COMPOUND_OK));
        assert!(matches!(results[0], Msg::Rwalk { .. }));
        assert!(matches!(results[1], Msg::Rstat { .. }));
        assert!(matches!(results[2], Msg::Rclunk { .. }));

        let ops = [
            Msg::Twalk {
                tag: 30,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"Docs".to_vec(), b"Embedded".to_vec(), b"hello".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 100 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(&results[2], Msg::Rread { data, .. } if data == b"hello"));
    }

    #[test]
    fn fs_serves_nested_streams() {
        use r9_9p::{Msg, NOFID, Server};
        let mut fs = OleFs::parse(&compound()).unwrap();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"Docs".to_vec()] },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 3, fid: 1, newfid: 2, wname: vec![b"Embedded".to_vec()] },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 4, fid: 2, newfid: 3, wname: vec![b"hello".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 5, fid: 3, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 6, fid: 3, offset: 0, count: 100 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data, b"hello");

        server.handle(
            Msg::Twalk { tag: 7, fid: 0, newfid: 4, wname: vec![b"Big".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 8, fid: 4, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 9, fid: 4, offset: 4996, count: 100 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data, [0xa5; 4]);
    }
}
