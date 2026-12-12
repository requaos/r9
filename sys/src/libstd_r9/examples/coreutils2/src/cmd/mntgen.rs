//! `mntgen` — a synthetic 9P directory of mount points (`mntgen(1)`).
//!
//! A walk to a name under the root makes that name: the tree is a
//! dictionary of whatever mount points a client asked for.  Children are
//! empty directories, as the donor's are.

use std::collections::BTreeMap;
use std::io::Write;

use r9_9p::{DMDIR, Fid, Handler, OREAD, Qid, Result, Stat};

use crate::hash;

/// The synthetic tree.
pub struct Mntgen {
    names: Vec<Vec<u8>>,
    paths: BTreeMap<u64, Vec<u8>>,
    time: u32,
}

impl Default for Mntgen {
    fn default() -> Mntgen {
        Mntgen::new()
    }
}

impl Mntgen {
    pub fn new() -> Mntgen {
        Mntgen { names: Vec::new(), paths: BTreeMap::new(), time: crate::text::now() as u32 }
    }

    fn root(&self) -> Qid {
        Qid::new(Qid::QTDIR, 0, 0)
    }

    fn qid_of(&self, path: u64) -> Qid {
        Qid::new(Qid::QTDIR, 0, path)
    }

    fn path_of(name: &[u8]) -> u64 {
        let digest = hash::md5(name);
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest[..8]);
        u64::from_be_bytes(bytes) & ((1 << 48) - 1)
    }

    fn ensure(&mut self, name: &[u8]) -> Result<u64> {
        let path = Self::path_of(name);
        if self.paths.contains_key(&path) {
            return Ok(path);
        }
        self.paths.insert(path, name.to_vec());
        self.names.push(name.to_vec());
        Ok(path)
    }

    fn stat_of(&self, path: u64) -> Stat {
        let (name, time) = if path == 0 {
            (b"/".to_vec(), self.time)
        } else {
            (self.paths.get(&path).cloned().unwrap_or_default(), self.time)
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid_of(path),
            mode: DMDIR | 0o555,
            atime: time,
            mtime: time,
            length: 0,
            name,
            uid: b"sys".to_vec(),
            gid: b"sys".to_vec(),
            muid: b"sys".to_vec(),
        }
    }

    fn records(&self) -> Vec<Vec<u8>> {
        self.names
            .iter()
            .map(|name| Self::path_of(name))
            .map(|path| self.stat_of(path).to_vec().unwrap_or_default())
            .collect()
    }
}

impl Handler for Mntgen {
    type Aux = u64;

    fn name(&self) -> &str {
        "mntgen"
    }

    fn attach(&mut self, fid: &mut Fid<u64>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
        if !aname.is_empty() {
            return Err("invalid attach specifier".into());
        }
        fid.aux = Some(0);
        Ok(self.root())
    }

    fn clone(&mut self, from: &Fid<u64>, to: &mut Fid<u64>) -> Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<u64>, name: &[u8]) -> Result<Qid> {
        let path = fid.aux.ok_or("path not found")?;
        if path == 0 {
            if name == b".." {
                fid.aux = Some(0);
                return Ok(self.root());
            }
            let child = self.ensure(name)?;
            fid.aux = Some(child);
            return Ok(self.qid_of(child));
        }
        if name == b".." {
            fid.aux = Some(0);
            return Ok(self.root());
        }
        Err("path not found".into())
    }

    fn open(&mut self, fid: &mut Fid<u64>, mode: u8) -> Result<(Qid, u32)> {
        if mode & 3 != OREAD || mode & r9_9p::OTRUNC != 0 {
            return Err("permission denied".into());
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<u64>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let path = fid.aux.ok_or("path not found")?;
        if path != 0 {
            return Ok(0);
        }
        let records = self.records();
        let total: usize = records.iter().map(Vec::len).sum();
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset >= total {
            return Ok(0);
        }
        let mut at = 0usize;
        let mut index = 0usize;
        while index < records.len() && at + records[index].len() <= offset {
            at += records[index].len();
            index += 1;
        }
        if at != offset {
            return Err("bad offset".into());
        }
        let mut written = 0usize;
        while index < records.len() && written + records[index].len() <= buf.len() {
            buf[written..written + records[index].len()].copy_from_slice(&records[index]);
            written += records[index].len();
            index += 1;
        }
        Ok(written)
    }

    fn write(&mut self, _fid: &mut Fid<u64>, _offset: i64, _data: &[u8]) -> Result<u32> {
        Err("permission denied".into())
    }

    fn stat(&mut self, fid: &Fid<u64>) -> Result<Stat> {
        let path = fid.aux.ok_or("path not found")?;
        Ok(self.stat_of(path))
    }
}

/// `mntgen [-s srvname] [mtpt]`.
pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut service = None;
    let mut mountpoint = "/n".to_string();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-D" => {}
            "-s" => {
                index += 1;
                match args.get(index) {
                    Some(name) => service = Some(name.clone()),
                    None => {
                        let _ = writeln!(err, "usage: mntgen [-s srvname] [mtpt]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: mntgen [-s srvname] [mtpt]");
                return 2;
            }
            other => mountpoint = other.to_string(),
        }
        index += 1;
    }
    #[cfg(target_os = "r9")]
    {
        serve(service, &mountpoint, err)
    }
    #[cfg(not(target_os = "r9"))]
    {
        let _ = (service, mountpoint);
        let _ = writeln!(err, "mntgen: serving is an r9 target's");
        1
    }
}

#[cfg(target_os = "r9")]
fn serve(service: Option<String>, mountpoint: &str, err: &mut dyn Write) -> i32 {
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount, post_service};
    use std::path::Path;
    use std::thread;

    let (server_end, speaker) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(error) => {
            let _ = writeln!(err, "mntgen: pipe: {error}");
            return 1;
        }
    };
    let server = thread::spawn(move || {
        let mut connection = std::fs::File::from(OwnedFd::from(server_end));
        let mut fs = Mntgen::new();
        r9_9p::serve(&mut connection, &mut fs)
    });
    let _posting = match &service {
        Some(name) => match post_service(name, speaker.as_fd()) {
            Ok(posting) => Some(posting),
            Err(error) => {
                let _ = writeln!(err, "mntgen: post /srv/{name}: {error}");
                return 1;
            }
        },
        None => None,
    };
    if let Err(error) = mount(
        speaker.as_fd(),
        None,
        Path::new(mountpoint),
        MountFlags::MAFTER | MountFlags::MCREATE,
        "",
    ) {
        let _ = writeln!(err, "mntgen: mount {mountpoint}: {error}");
        return 1;
    }
    drop(speaker);
    match server.join() {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            let _ = writeln!(err, "mntgen: session: {error}");
            1
        }
        Err(_) => {
            let _ = writeln!(err, "mntgen: server thread panicked");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_makes_a_name_and_a_child_has_none() {
        let mut fs = Mntgen::new();
        let mut root = Fid::<u64>::new(1);
        fs.attach(&mut root, b"glenda", b"").unwrap();
        let a = fs.walk1(&mut root, b"a").unwrap();
        assert_eq!(a.path, Mntgen::path_of(b"a"));
        let mut other = Fid::<u64>::new(2);
        fs.attach(&mut other, b"glenda", b"").unwrap();
        let again = fs.walk1(&mut other, b"a").unwrap();
        assert_eq!(a, again);
        assert!(fs.walk1(&mut other, b"inside").is_err());
        assert_eq!(fs.walk1(&mut other, b"..").unwrap().path, 0);
    }

    #[test]
    fn the_root_reads_as_stat_records() {
        let mut fs = Mntgen::new();
        let mut root = Fid::<u64>::new(1);
        fs.attach(&mut root, b"glenda", b"").unwrap();
        fs.walk1(&mut root, b"one").unwrap();
        fs.walk1(&mut root, b"..").unwrap();
        fs.walk1(&mut root, b"two").unwrap();
        fs.walk1(&mut root, b"..").unwrap();
        let mut buffer = vec![0u8; 4096];
        let count = fs.read(&mut root, 0, &mut buffer).unwrap();
        let (first, used) = Stat::decode(&buffer[..count]).unwrap();
        assert_eq!(first.name, b"one");
        let (second, _) = Stat::decode(&buffer[used..count]).unwrap();
        assert_eq!(second.name, b"two");
        assert!(first.qid.is_dir());
    }

    #[test]
    fn writing_is_refused_and_arguments_parse() {
        use r9_9p::OWRITE;
        let mut fs = Mntgen::new();
        let mut root = Fid::<u64>::new(1);
        fs.attach(&mut root, b"glenda", b"").unwrap();
        assert!(fs.open(&mut root, OWRITE).is_err());
        assert!(fs.write(&mut root, 0, b"x").is_err());
        let mut err = Vec::new();
        assert_eq!(run(&["-s".to_string()], &mut err), 2);
        assert_eq!(run(&["-z".to_string()], &mut err), 2);
        let _ = OREAD;
    }
}
