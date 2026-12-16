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

/// The serving child's first argument: this image run again to serve its
/// standard input.
pub const CHILD: &str = "--child";

/// `postmountsrv`'s two halves: a detached server, then the mount.
pub trait Launch {
    type Client;
    /// Starts the server, which posts `/srv/<service>` when named, and
    /// returns the client end of its conversation.
    fn spawn(&mut self, service: Option<&str>) -> std::result::Result<Self::Client, String>;
    /// Mounts the client end after `mountpoint`.
    fn mount(&mut self, client: Self::Client, mountpoint: &str) -> std::result::Result<(), String>;
}

/// The caller's half: start the server, mount it, and return.
pub fn launch(
    launcher: &mut impl Launch,
    service: Option<&str>,
    mountpoint: &str,
    err: &mut dyn Write,
) -> i32 {
    let client = match launcher.spawn(service) {
        Ok(client) => client,
        Err(error) => {
            let _ = writeln!(err, "mntgen: {error}");
            return 1;
        }
    };
    if let Err(error) = launcher.mount(client, mountpoint) {
        let _ = writeln!(err, "mntgen: mount {mountpoint}: {error}");
        return 1;
    }
    0
}

/// Serves the synthetic tree on `conn` until its end of file.
pub fn serve_on<C: Read + Write>(conn: &mut C) -> std::io::Result<()> {
    r9_9p::serve(conn, &mut Mntgen::new())
}

/// `mntgen [-s srvname] [mtpt]`.
pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let (child, args) = match args.split_first() {
        Some((first, rest)) if first == CHILD => (true, rest),
        _ => (false, args),
    };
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
    if child {
        return serve_child(service.as_deref(), err);
    }
    #[cfg(target_os = "r9")]
    {
        launch(&mut target::Exec, service.as_deref(), &mountpoint, err)
    }
    #[cfg(not(target_os = "r9"))]
    {
        let _ = (service, mountpoint);
        let _ = writeln!(err, "mntgen: serving is an r9 target's");
        1
    }
}

fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "usage: mntgen [-s srvname] [mtpt]");
    2
}

/// The serving child: posts the client end on its standard output when
/// named, then serves its standard input until the last client goes.
#[cfg(target_os = "r9")]
fn serve_child(service: Option<&str>, err: &mut dyn Write) -> i32 {
    use std::os::fd::AsFd;
    use std::os::r9::post_service;

    let mut conn = match std::io::stdin().as_fd().try_clone_to_owned() {
        Ok(fd) => std::fs::File::from(fd),
        Err(error) => {
            let _ = writeln!(err, "mntgen: stdin: {error}");
            return 1;
        }
    };
    let _posting = match service {
        Some(name) => match post_service(name, std::io::stdout().as_fd()) {
            Ok(posting) => Some(posting),
            Err(error) => {
                let _ = writeln!(err, "mntgen: post /srv/{name}: {error}");
                return 1;
            }
        },
        None => None,
    };
    match serve_on(&mut conn) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "mntgen: session: {error}");
            1
        }
    }
}

#[cfg(not(target_os = "r9"))]
fn serve_child(_service: Option<&str>, err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "mntgen: serving is an r9 target's");
    1
}

#[cfg(target_os = "r9")]
mod target {
    use std::fs::File;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{CHILD, Launch};

    /// The donor's fork as an exec of this image.  `spawn` forks under
    /// `RFNAMEG|RFNOTEG`, so the server outlives this process and keeps
    /// the name space as it was before the mount.
    pub struct Exec;

    impl Launch for Exec {
        type Client = OwnedFd;

        fn spawn(&mut self, service: Option<&str>) -> Result<OwnedFd, String> {
            let (server, client) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
            let client = OwnedFd::from(client);
            let program = self_program()?;
            let mut command = Command::new(&program);
            let named = program.file_name().and_then(|name| name.to_str());
            if named.and_then(crate::canonical) != Some("mntgen") {
                command.arg("mntgen");
            }
            command.arg(CHILD).stdin(Stdio::from(File::from(OwnedFd::from(server))));
            match service {
                Some(name) => {
                    let posted = client.try_clone().map_err(|e| format!("dup: {e}"))?;
                    command.args(["-s", name]).stdout(Stdio::from(File::from(posted)));
                }
                None => {
                    command.stdout(Stdio::null());
                }
            }
            command.spawn().map_err(|e| format!("starting the server: {e}"))?;
            Ok(client)
        }

        // The mount's version and attach wait on the child, which posts first.
        fn mount(&mut self, client: OwnedFd, mountpoint: &str) -> Result<(), String> {
            mount(client.as_fd(), None, Path::new(mountpoint), MountFlags::MAFTER, "")
                .map_err(|e| e.to_string())
        }
    }

    fn self_program() -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        if exe.components().count() == 1 { Ok(Path::new("/bin").join(exe)) } else { Ok(exe) }
    }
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

        fn spawn(&mut self, service: Option<&str>) -> std::result::Result<UnixStream, String> {
            if self.refuse {
                return Err("starting the server: refused".into());
            }
            let (mut server, client) = UnixStream::pair().map_err(|e| e.to_string())?;
            self.posted = service.map(str::to_string);
            thread::spawn(move || serve_on(&mut server));
            Ok(client)
        }

        fn mount(
            &mut self,
            mut client: UnixStream,
            _mountpoint: &str,
        ) -> std::result::Result<(), String> {
            version_and_attach(&mut client);
            self.mounted = Some(client);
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
            let code = launch(&mut host, Some("mg"), "/n", &mut Vec::new());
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
        assert_eq!(launch(&mut host, None, "/n", &mut err), 1);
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
