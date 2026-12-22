//! `aux/flashfs`: build and serve a small journal-free flash image.
//!
//! The image is a header (`ROO0`, version, entry count) and a table of
//! `name`, `mode`, `data` records.  `mkflashfs` builds one from a
//! directory; `flashfs` serves it read-only over 9P.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

/// The image magic.
pub const MAGIC: &[u8; 4] = b"ROO0";
/// The format version.
pub const VERSION: u8 = 1;

/// One image entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The Unix mode bits.
    pub mode: u16,
    /// The file's bytes.
    pub data: Vec<u8>,
}

/// A flash image.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlashImage {
    /// Entries by path.
    pub entries: BTreeMap<String, Entry>,
}

impl FlashImage {
    /// An empty image.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace a file.
    pub fn add(&mut self, name: impl Into<String>, mode: u16, data: Vec<u8>) {
        self.entries.insert(name.into(), Entry { mode, data });
    }

    /// Build an image from a directory tree.
    pub fn from_dir(root: &Path) -> std::io::Result<Self> {
        let mut image = Self::new();
        collect(root, root, &mut image)?;
        Ok(image)
    }

    /// The image bytes.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&(self.entries.len() as u16).to_be_bytes());
        for (name, entry) in &self.entries {
            out.extend_from_slice(&(name.len() as u16).to_be_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&entry.mode.to_be_bytes());
            out.extend_from_slice(&(entry.data.len() as u32).to_be_bytes());
            out.extend_from_slice(&entry.data);
        }
        out
    }

    /// Parse an image.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 7 {
            return Err(String::from("short image"));
        }
        if &bytes[..4] != MAGIC {
            return Err(String::from("bad magic"));
        }
        if bytes[4] != VERSION {
            return Err(format!("unknown version {}", bytes[4]));
        }
        let count = u16::from_be_bytes([bytes[5], bytes[6]]) as usize;
        let mut at = 7;
        let mut image = Self::new();
        for _ in 0..count {
            if bytes.len() < at + 2 {
                return Err(String::from("short name length"));
            }
            let name_len = u16::from_be_bytes([bytes[at], bytes[at + 1]]) as usize;
            at += 2;
            if bytes.len() < at + name_len + 6 {
                return Err(String::from("short entry"));
            }
            let name = String::from_utf8(bytes[at..at + name_len].to_vec())
                .map_err(|_| String::from("name is not UTF-8"))?;
            at += name_len;
            let mode = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
            at += 2;
            let data_len =
                u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
                    as usize;
            at += 4;
            if bytes.len() < at + data_len {
                return Err(String::from("short data"));
            }
            let data = bytes[at..at + data_len].to_vec();
            at += data_len;
            image.entries.insert(name, Entry { mode, data });
        }
        if at != bytes.len() {
            return Err(String::from("trailing image bytes"));
        }
        Ok(image)
    }
}

fn collect(root: &Path, dir: &Path, image: &mut FlashImage) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            collect(root, &path, image)?;
        } else if metadata.is_file() {
            let name = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('/', "_");
            image.add(name, 0o644, fs::read(&path)?);
        }
    }
    Ok(())
}

/// A read-only 9P server over an image.
#[derive(Clone, Debug)]
pub struct FlashFs {
    /// The image.
    pub image: FlashImage,
}

impl FlashFs {
    /// A filesystem over an image.
    pub fn new(image: FlashImage) -> Self {
        Self { image }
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
            mode: if file {
                self.image.entries.get(name).map(|entry| u32::from(entry.mode)).unwrap_or(0o444)
            } else {
                DMDIR | 0o555
            },
            length: self.image.entries.get(name).map(|entry| entry.data.len() as i64).unwrap_or(0),
            name: if file { name.as_bytes().to_vec() } else { b"/".to_vec() },
            uid: b"flash".to_vec(),
            gid: b"flash".to_vec(),
            muid: b"flash".to_vec(),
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

impl Handler for FlashFs {
    type Aux = String;

    fn name(&self) -> &str {
        "flashfs"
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
        if !self.image.entries.contains_key(&name) {
            return Err(format!("no such file: {name}"));
        }
        fid.aux = Some(name.clone());
        Ok(self.qid(&name))
    }

    fn read(&mut self, fid: &mut Fid<String>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let name = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        let data = if name == "/" {
            let mut all = Vec::new();
            for entry in self.image.entries.keys() {
                if let Some(record) = self.stat_of(entry).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.image.entries.get(&name).map(|entry| entry.data.clone()).unwrap_or_default()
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
        Err(String::from("read-only image"))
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
    use crate::util::TempDir;
    use r9_9p::{Msg, NOFID, Server};

    #[test]
    fn images_build_and_parse() {
        let mut image = FlashImage::new();
        image.add("hello.txt", 0o644, b"hello".to_vec());
        image.add("bin/run", 0o755, vec![1, 2, 3]);
        let bytes = image.build();
        assert_eq!(&bytes[..4], MAGIC);
        let parsed = FlashImage::parse(&bytes).unwrap();
        assert_eq!(parsed, image);
        assert!(FlashImage::parse(b"bad").is_err());
        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(FlashImage::parse(&truncated).is_err());
        let mut trailing = bytes;
        trailing.push(0);
        assert!(FlashImage::parse(&trailing).is_err());
    }

    #[test]
    fn a_directory_becomes_an_image() {
        let dir = TempDir::new("flash").unwrap();
        std::fs::create_dir(dir.join("bin")).unwrap();
        std::fs::write(dir.join("notes.txt"), b"notes").unwrap();
        std::fs::write(dir.join("bin/run"), b"run").unwrap();
        let image = FlashImage::from_dir(dir.path()).unwrap();
        assert_eq!(image.entries.len(), 2);
        assert_eq!(image.entries["notes.txt"].data, b"notes");
        assert_eq!(image.entries["bin_run"].data, b"run");
    }

    fn compound_result(
        server: &mut Server<FlashFs>,
        fs: &mut FlashFs,
        tag: u16,
        ops: &[Msg],
    ) -> (u16, u16, Vec<Msg>) {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let (reply, _) = server.handle_extended(
            Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            fs,
        );
        let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            panic!("expected Rcompound, got {reply:?}");
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = Msg::decode(rest).unwrap();
            results.push(message);
            rest = &rest[took..];
        }
        (num_completed, status, results)
    }

    #[test]
    fn extended_compound_and_immutable_volatility() {
        use r9_9p::{FID_CURRENT, NOFID, NOTAG, OREAD, VERSION_EXTENDED};
        let mut image = FlashImage::new();
        image.add("hello", 0o644, b"hi".to_vec());
        let mut fs = FlashFs::new(image);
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
            wname: vec![b"hello".to_vec()],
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
                wname: vec![b"hello".to_vec()],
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
                wname: vec![b"hello".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 100 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(&results[2], Msg::Rread { data, .. } if data == b"hi"));
    }

    #[test]
    fn fs_serves_the_image() {
        let mut image = FlashImage::new();
        image.add("hello", 0o644, b"hi".to_vec());
        let mut fs = FlashFs::new(image);
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"hello".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 100 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data, b"hi");
        let bad = Msg::Twalk { tag: 5, fid: 0, newfid: 2, wname: vec![b"nope".to_vec()] };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
    }
}
