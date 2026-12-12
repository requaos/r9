//! `aux/stub`: a one-child 9P filesystem, used to hold a mount point.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

/// A stub filesystem: a root directory with one named child.
#[derive(Clone, Debug)]
pub struct StubFs {
    /// The child's name.
    pub name: String,
    /// Whether the child is a directory.
    pub directory: bool,
}

impl StubFs {
    /// A stub with a file child.
    pub fn file(name: impl Into<String>) -> Self {
        Self { name: name.into(), directory: false }
    }

    /// A stub with a directory child.
    pub fn dir(name: impl Into<String>) -> Self {
        Self { name: name.into(), directory: true }
    }

    fn qid(&self, path: u64) -> Qid {
        if path == 1 || (path == 2 && self.directory) {
            Qid::new(Qid::QTDIR, 0, path)
        } else {
            Qid::new(Qid::QTFILE, 0, path)
        }
    }

    fn stat_of(&self, path: u64) -> Stat {
        Stat {
            qid: self.qid(path),
            mode: if path == 1 || (path == 2 && self.directory) { DMDIR | 0o555 } else { 0o444 },
            name: if path == 1 { b"/".to_vec() } else { self.name.as_bytes().to_vec() },
            uid: b"stub".to_vec(),
            gid: b"stub".to_vec(),
            muid: b"stub".to_vec(),
            ..Stat::default()
        }
    }
}

impl Handler for StubFs {
    type Aux = u64;

    fn name(&self) -> &str {
        "stub"
    }

    fn attach(&mut self, fid: &mut Fid<u64>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(1);
        Ok(self.qid(1))
    }

    fn clone(&mut self, from: &Fid<u64>, to: &mut Fid<u64>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<u64>, name: &[u8]) -> P9Result<Qid> {
        let path = fid.aux.unwrap_or(1);
        match (path, name) {
            (1, b"..") => Ok(self.qid(1)),
            (1, name) if name == self.name.as_bytes() => {
                fid.aux = Some(2);
                Ok(self.qid(2))
            }
            (2, b"..") => {
                fid.aux = Some(1);
                Ok(self.qid(1))
            }
            _ => Err(String::from("path not found")),
        }
    }

    fn read(&mut self, fid: &mut Fid<u64>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let path = fid.aux.unwrap_or(1);
        let data =
            if path == 1 { self.stat_of(2).to_vec().unwrap_or_default() } else { Vec::new() };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, _fid: &mut Fid<u64>, _offset: i64, _data: &[u8]) -> P9Result<u32> {
        Err(String::from("no writing"))
    }

    fn stat(&mut self, fid: &Fid<u64>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.unwrap_or(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server, Stat};

    #[test]
    fn a_stub_lists_and_reads_its_child() {
        let mut fs = StubFs::file("hello");
        let mut server = Server::<StubFs>::new();
        assert!(matches!(
            server.handle(
                Msg::Tattach {
                    tag: 1,
                    fid: 0,
                    afid: NOFID,
                    uname: b"u".to_vec(),
                    aname: Vec::new()
                },
                &mut fs
            ),
            Msg::Rattach { .. }
        ));
        let walk = Msg::Twalk { tag: 4, fid: 0, newfid: 1, wname: vec![b"hello".to_vec()] };
        assert!(matches!(server.handle(walk, &mut fs), Msg::Rwalk { .. }));
        let Msg::Rstat { stat, .. } = server.handle(Msg::Tstat { tag: 5, fid: 1 }, &mut fs) else {
            panic!("stat")
        };
        assert_eq!(Stat::decode(&stat).unwrap().0.mode, 0o444);
        server.handle(Msg::Topen { tag: 2, fid: 0, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 3, fid: 0, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!("read")
        };
        let record = Stat::decode(&data).unwrap().0;
        assert_eq!(record.name, b"hello");
        let bad = Msg::Twalk { tag: 6, fid: 0, newfid: 2, wname: vec![b"nope".to_vec()] };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
    }

    #[test]
    fn a_directory_stub_reports_a_directory() {
        let fs = StubFs::dir("mnt");
        assert!(fs.stat_of(2).mode & DMDIR != 0);
    }
}
