//! `mntgen` — a synthetic 9P directory of mount points (`mntgen(1)`).
//!
//! A walk to a name under the root makes that name: the tree is a
//! dictionary of whatever mount points a client asked for.  Children are
//! empty directories, as the donor's are.
//!
//! As the donor's `postmountsrv`, the caller starts a detached server,
//! mounts it `MAFTER` and exits; the server serves until its last client
//! goes.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use r9_9p::postmount::{self, Launch, Post};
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

/// mntgen.c's `threadpostmountsrv(&fs, service, mtpt, MAFTER)`: lib9p's
/// posting, held by the server.
pub fn post(service: Option<&str>, mountpoint: &str) -> Post {
    Post::new(service, Some(mountpoint), postmount::MAFTER)
}

/// The caller's half: start the server, mount it, and return.
pub fn launch(launcher: &mut impl Launch, post: &Post, err: &mut dyn Write) -> i32 {
    match postmount::postmountsrv(launcher, post) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "mntgen: {error}");
            1
        }
    }
}

/// Serves the synthetic tree on `conn` until its end of file.
pub fn serve_on<C: Read + Write>(conn: &mut C) -> std::io::Result<()> {
    r9_9p::serve(conn, &mut Mntgen::new())
}

/// `mntgen [-s srvname] [mtpt]`.
pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let (child, args) = postmount::split_child(args);
    let mut service = None;
    let mut mountpoint = "/n".to_string();
    let mut operands = 0;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-D" => {}
            "-s" => {
                index += 1;
                match args.get(index) {
                    Some(name) => service = Some(name.clone()),
                    None => return usage(err),
                }
            }
            other if other.starts_with('-') && other != "-" => return usage(err),
            other => {
                operands += 1;
                mountpoint = other.to_string();
            }
        }
        index += 1;
    }
    if operands > 1 {
        return usage(err);
    }
    let outcome = match child {
        Some(child) => postmount::serve_child(&child, serve_on),
        None => postmount::start_tool(
            &post(service.as_deref(), &mountpoint),
            "mntgen",
            crate::canonical,
            args,
        ),
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "mntgen: {error}");
            1
        }
    }
}

fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "usage: mntgen [-s srvname] [mtpt]");
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, read_message, write_message};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn call(conn: &mut UnixStream, message: Msg) -> Msg {
        write_message(conn, &message.to_vec().unwrap()).unwrap();
        let bytes = read_message(conn, 1 << 16).unwrap().unwrap();
        Msg::decode(&bytes).unwrap().0
    }

    fn version_and_attach(conn: &mut UnixStream) {
        let reply =
            call(conn, Msg::Tversion { tag: 0xffff, msize: 8216, version: b"9P2000".to_vec() });
        assert!(matches!(reply, Msg::Rversion { .. }), "{reply:?}");
        let attach =
            Msg::Tattach { tag: 1, fid: 0, afid: !0, uname: b"none".to_vec(), aname: vec![] };
        let reply = call(conn, attach);
        assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
    }

    fn walk(conn: &mut UnixStream, newfid: u32, name: &[u8]) -> Msg {
        call(conn, Msg::Twalk { tag: 2, fid: 0, newfid, wname: vec![name.to_vec()] })
    }

    /// The host's fork and mount: a detached thread serves, and the
    /// "kernel" keeps the client end once mounted.
    #[derive(Default)]
    struct Host {
        mounted: Option<UnixStream>,
        posted: Option<String>,
        refuse: bool,
    }

    impl Launch for Host {
        type Client = UnixStream;

        fn spawn(&mut self, post: &Post) -> std::result::Result<UnixStream, String> {
            if self.refuse {
                return Err("starting the server: refused".into());
            }
            let (mut server, client) = UnixStream::pair().map_err(|e| e.to_string())?;
            self.posted = post.child().srvname;
            thread::spawn(move || serve_on(&mut server));
            Ok(client)
        }

        fn post(
            &mut self,
            _client: &UnixStream,
            srvname: &str,
            _posting: postmount::Posting,
        ) -> std::result::Result<(), String> {
            Err(format!("mntgen's {srvname} is held, not lasting"))
        }

        fn mount(
            &mut self,
            client: &UnixStream,
            _mountpoint: &str,
            flags: u32,
        ) -> std::result::Result<(), String> {
            assert_eq!(flags, postmount::MAFTER);
            let mut client = client.try_clone().map_err(|e| e.to_string())?;
            version_and_attach(&mut client);
            self.mounted = Some(client);
            Ok(())
        }

        fn wait_posted(&mut self, _srvname: &str) -> std::result::Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn the_server_answers_version_attach_and_walk_and_ends_at_eof() {
        let (mut server, mut client) = UnixStream::pair().unwrap();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || done.send(serve_on(&mut server).is_ok()));
        version_and_attach(&mut client);
        let reply = walk(&mut client, 1, b"keys");
        assert!(matches!(reply, Msg::Rwalk { ref wqid, .. } if wqid.len() == 1), "{reply:?}");
        drop(client);
        assert_eq!(finished.recv_timeout(Duration::from_secs(5)), Ok(true));
    }

    #[test]
    fn the_caller_returns_once_mounted_and_the_server_lives_on() {
        let (done, returned) = mpsc::channel();
        thread::spawn(move || {
            let mut host = Host::default();
            let code = launch(&mut host, &post(Some("mg"), "/n"), &mut Vec::new());
            done.send((code, host)).unwrap();
        });
        let (code, mut host) = returned.recv_timeout(Duration::from_secs(5)).expect("wedged");
        assert_eq!(code, 0);
        assert_eq!(host.posted.as_deref(), Some("mg"));
        let conn = host.mounted.as_mut().unwrap();
        let reply = walk(conn, 2, b"factotum");
        assert!(matches!(reply, Msg::Rwalk { ref wqid, .. } if wqid.len() == 1), "{reply:?}");
    }

    #[test]
    fn a_server_that_will_not_start_is_a_failure() {
        let mut host = Host { refuse: true, ..Host::default() };
        let mut err = Vec::new();
        assert_eq!(launch(&mut host, &post(None, "/n"), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("refused"));
    }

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
        assert_eq!(run(&["/a".to_string(), "/b".to_string()], &mut err), 2);
        let _ = OREAD;
    }
}
