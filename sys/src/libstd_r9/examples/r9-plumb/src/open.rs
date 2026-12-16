//! `plumbopen`: a port of the plumber's by name, wherever the plumber is.

use std::fs::File;
use std::io;

/// `OREAD`.
pub const OREAD: u8 = 0;
/// `OWRITE`.
pub const OWRITE: u8 = 1;
/// `ORDWR`.
pub const ORDWR: u8 = 2;
/// `OCEXEC`.
pub const OCEXEC: u8 = 32;

/// What `plumbopen` asks of the name space: `access`, `getenv`, the
/// mount of a posted service, `open` and `create`.
pub trait Namespace {
    type File;
    /// `access(path, AWRITE)`: an open for writing, closed again.
    fn access_write(&mut self, path: &str) -> io::Result<()>;
    fn getenv(&mut self, name: &str) -> Option<String>;
    /// `open(srv, ORDWR)` and `mount(fd, -1, mtpt, MREPL, "")`.
    fn mount_srv(&mut self, srv: &str, mtpt: &str) -> io::Result<()>;
    fn open(&mut self, path: &str, omode: u8) -> io::Result<Self::File>;
    fn create(&mut self, path: &str, omode: u8, perm: u32) -> io::Result<Self::File>;
}

/// `plumbopen(name, omode)` in the running process's name space.
pub fn open(name: &str, omode: u8) -> io::Result<File> {
    open_in(&mut System, name, omode)
}

/// `plumbopen` against `ns`. A rooted name is opened as it is. Otherwise
/// the plumber is `/mnt/plumb` when its `send` takes a write, else
/// `/mnt/term/mnt/plumb` (a cpu session's terminal), else `$plumbsrv`
/// mounted on `/mnt/plumb`. The port is then opened, or created 0600
/// (for plumbers that make ports on demand), and a failed create answers
/// the open's error.
pub fn open_in<N: Namespace>(ns: &mut N, name: &str, omode: u8) -> io::Result<N::File> {
    if name.starts_with('/') {
        return ns.open(name, omode);
    }
    let plumber = if ns.access_write("/mnt/plumb/send").is_ok() {
        "/mnt/plumb"
    } else if ns.access_write("/mnt/term/mnt/plumb/send").is_ok() {
        "/mnt/term/mnt/plumb"
    } else {
        let srv = ns.getenv("plumbsrv").ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no plumber: $plumbsrv not set")
        })?;
        ns.mount_srv(&srv, "/mnt/plumb")?;
        ns.access_write("/mnt/plumb/send")?;
        "/mnt/plumb"
    };
    let path = format!("{plumber}/{name}");
    match ns.open(&path, omode) {
        Ok(fd) => Ok(fd),
        Err(err) => ns.create(&path, omode, 0o600).map_err(|_| err),
    }
}

/// The process's own name space.
pub struct System;

fn options(omode: u8) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    match omode & 3 {
        OWRITE => options.write(true),
        ORDWR => options.read(true).write(true),
        _ => options.read(true),
    };
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::OpenOptionsExt;
        options.close_on_exec(omode & OCEXEC != 0);
    }
    options
}

impl Namespace for System {
    type File = File;

    fn access_write(&mut self, path: &str) -> io::Result<()> {
        std::fs::OpenOptions::new().write(true).open(path).map(drop)
    }

    fn getenv(&mut self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    #[cfg(target_os = "r9")]
    fn mount_srv(&mut self, srv: &str, mtpt: &str) -> io::Result<()> {
        use std::os::fd::AsFd;
        use std::os::r9::MountFlags;
        let fd = std::fs::OpenOptions::new().read(true).write(true).open(srv)?;
        std::os::r9::mount(fd.as_fd(), None, std::path::Path::new(mtpt), MountFlags::MREPL, "")
    }

    #[cfg(not(target_os = "r9"))]
    fn mount_srv(&mut self, _srv: &str, _mtpt: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "mounting a service is an r9 target's"))
    }

    fn open(&mut self, path: &str, omode: u8) -> io::Result<File> {
        options(omode).open(path)
    }

    fn create(&mut self, path: &str, omode: u8, perm: u32) -> io::Result<File> {
        let mut options = options(omode);
        options.write(true).create(true).truncate(true);
        #[cfg(target_os = "r9")]
        {
            use std::os::r9::fs::OpenOptionsExt;
            options.mode(perm);
        }
        #[cfg(not(target_os = "r9"))]
        let _ = perm;
        options.open(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        writable: Vec<&'static str>,
        env: Option<String>,
        mounted: bool,
        files: Vec<&'static str>,
        creatable: bool,
        log: Vec<String>,
    }

    fn refused() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "file does not exist")
    }

    impl Namespace for Fake {
        type File = String;

        fn access_write(&mut self, path: &str) -> io::Result<()> {
            self.log.push(format!("access {path}"));
            let mounted = self.mounted && path == "/mnt/plumb/send";
            if mounted || self.writable.contains(&path) { Ok(()) } else { Err(refused()) }
        }

        fn getenv(&mut self, _name: &str) -> Option<String> {
            self.env.clone()
        }

        fn mount_srv(&mut self, srv: &str, mtpt: &str) -> io::Result<()> {
            self.log.push(format!("mount {srv} {mtpt}"));
            self.mounted = true;
            Ok(())
        }

        fn open(&mut self, path: &str, omode: u8) -> io::Result<String> {
            self.log.push(format!("open {path} {omode}"));
            if self.files.contains(&path) || self.mounted {
                Ok(path.into())
            } else {
                Err(refused())
            }
        }

        fn create(&mut self, path: &str, _omode: u8, perm: u32) -> io::Result<String> {
            self.log.push(format!("create {path} {perm:o}"));
            if self.creatable {
                Ok(path.into())
            } else {
                Err(io::Error::other("permission denied"))
            }
        }
    }

    #[test]
    fn the_local_plumber_comes_first() {
        let mut ns = Fake {
            writable: vec!["/mnt/plumb/send"],
            files: vec!["/mnt/plumb/edit"],
            ..Fake::default()
        };
        assert_eq!(open_in(&mut ns, "edit", OREAD).unwrap(), "/mnt/plumb/edit");
        assert_eq!(ns.log, ["access /mnt/plumb/send", "open /mnt/plumb/edit 0"]);
    }

    #[test]
    fn a_cpu_session_uses_the_terminals_plumber() {
        let mut ns = Fake {
            writable: vec!["/mnt/term/mnt/plumb/send"],
            files: vec!["/mnt/term/mnt/plumb/send"],
            ..Fake::default()
        };
        assert_eq!(open_in(&mut ns, "send", OWRITE).unwrap(), "/mnt/term/mnt/plumb/send");
    }

    #[test]
    fn plumbsrv_is_mounted_last_and_a_failed_create_answers_the_open() {
        let mut ns = Fake { env: Some("/srv/plumb.glenda.12".into()), ..Fake::default() };
        assert_eq!(open_in(&mut ns, "send", OWRITE).unwrap(), "/mnt/plumb/send");
        assert!(ns.log.contains(&"mount /srv/plumb.glenda.12 /mnt/plumb".to_string()));

        let mut ns = Fake::default();
        assert!(open_in(&mut ns, "send", OWRITE).is_err());
        assert!(!ns.log.iter().any(|l| l.starts_with("mount")));

        let mut ns = Fake { writable: vec!["/mnt/plumb/send"], ..Fake::default() };
        let err = open_in(&mut ns, "web", OREAD).unwrap_err();
        assert_eq!(err.to_string(), "file does not exist");
        assert_eq!(ns.log.last().unwrap(), "create /mnt/plumb/web 600");
    }

    #[test]
    fn a_rooted_name_is_opened_as_it_is() {
        let mut ns = Fake { files: vec!["/n/p/send"], ..Fake::default() };
        assert_eq!(open_in(&mut ns, "/n/p/send", OWRITE).unwrap(), "/n/p/send");
        assert_eq!(ns.log, ["open /n/p/send 1"]);
    }
}
