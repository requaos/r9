//! srvfs — Harvey's cmd/srvfs.c: exportfs on one end of a pipe, the tree
//! named to it and acked `OK`, the other end posted in `/srv` at `-p`'s
//! mode, and srvfs exits.  The posting outlives it, holding the pipe.

use std::io::{Read, Write};

pub const USAGE: &str = "usage: srvfs [-dR] [-p perm] [-P patternfile] [-e exportfs] srvname path";

/// What srvfs.c's `ARGBEGIN` leaves: the program to exec, its `arglist`,
/// the posting's mode, and the two operands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Srvfs {
    pub ename: String,
    pub argv: Vec<String>,
    pub perm: u32,
    pub srvname: String,
    pub path: String,
}

pub fn parse(args: &[String]) -> Result<Srvfs, String> {
    let mut o = Srvfs {
        ename: "/bin/exportfs".into(),
        argv: vec!["exportfs".into()],
        perm: 0o600,
        srvname: String::new(),
        path: String::new(),
    };
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        if arg == "--" {
            at += 1;
            break;
        }
        let Some(letters) = arg.strip_prefix('-').filter(|l| !l.is_empty()) else { break };
        for (i, c) in letters.char_indices() {
            let rest = &letters[i + c.len_utf8()..];
            let mut value = || -> Result<String, String> {
                if !rest.is_empty() {
                    return Ok(rest.to_string());
                }
                at += 1;
                args.get(at).cloned().ok_or_else(|| USAGE.to_string())
            };
            match c {
                'd' => o.argv.push("-d".into()),
                'R' => o.argv.push("-R".into()),
                'e' => o.ename = value()?,
                'p' => {
                    let p = value()?;
                    o.perm = u32::from_str_radix(&p, 8).map_err(|_| format!("srvfs: bad perm {p}"))?;
                }
                'P' => {
                    let file = value()?;
                    o.argv.extend(["-P".to_string(), file]);
                }
                _ => return Err(USAGE.into()),
            }
            if matches!(c, 'e' | 'p' | 'P') {
                break;
            }
        }
        at += 1;
    }
    let [srvname, path] = &args[at.min(args.len())..] else { return Err(USAGE.into()) };
    o.srvname = srvname.clone();
    o.path = path.clone();
    Ok(o)
}

/// The entry srvfs creates: a rooted name as given, else `/srv/<name>`.
pub fn post_path(srvname: &str) -> String {
    if srvname.starts_with('/') { srvname.to_string() } else { format!("/srv/{srvname}") }
}

/// srvfs's process: the pipe and fork, and the `/srv` create.
pub trait SrvfsOs {
    type Conn: Read + Write;
    /// Run `ename` with `argv` on one end of a new pipe (its 0 and 1),
    /// detached, and return the other end.
    fn spawn(&mut self, ename: &str, argv: &[String]) -> Result<Self::Conn, String>;
    /// `create(path, OWRITE, perm)`, the conversation's fd written, closed.
    fn post(&mut self, path: &str, conn: &Self::Conn, perm: u32) -> Result<(), String>;
}

pub fn run<O: SrvfsOs>(o: &Srvfs, os: &mut O) -> Result<(), String> {
    let mut conn = os.spawn(&o.ename, &o.argv)?;
    conn.write_all(o.path.as_bytes())
        .and_then(|_| conn.flush())
        .map_err(|e| format!("can't write pipe: {e}"))?;
    let mut buf = [0u8; 63];
    let n = conn.read(&mut buf).map_err(|e| format!("can't read pipe: {e}"))?;
    if &buf[..n] != b"OK" {
        return Err(format!("not OK ({n}): {}", String::from_utf8_lossy(&buf[..n])));
    }
    let path = post_path(&o.srvname);
    os.post(&path, &conn, o.perm).map_err(|e| format!("can't create {path}: {e}"))
}

#[cfg(target_os = "r9")]
pub mod live {
    use std::fs::File;
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use r9_9p::post::{Posting, post_at};

    pub struct Live;

    impl super::SrvfsOs for Live {
        type Conn = File;

        // An r9 pipe is two-way; Command::spawn forks under RFNAMEG|RFNOTEG.
        fn spawn(&mut self, ename: &str, argv: &[String]) -> Result<File, String> {
            let (theirs, mine) = std::io::pipe().map_err(|e| format!("can't pipe: {e}"))?;
            let theirs = File::from(OwnedFd::from(theirs));
            let out = theirs.try_clone().map_err(|e| format!("can't pipe: {e}"))?;
            Command::new(ename)
                .args(&argv[1..])
                .stdin(Stdio::from(theirs))
                .stdout(Stdio::from(out))
                .spawn()
                .map_err(|e| format!("can't exec exportfs: {e}"))?;
            Ok(File::from(OwnedFd::from(mine)))
        }

        fn post(&mut self, path: &str, conn: &File, perm: u32) -> Result<(), String> {
            post_at(Path::new(path), conn.as_fd(), Posting::Lasting(perm))
                .map(drop)
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn the_flags_build_exportfs_argv_in_order() {
        let o = parse(&args(&["-R", "-P", "pat", "-d", "-p", "666", "boot", "/boot"])).unwrap();
        assert_eq!(o.ename, "/bin/exportfs");
        assert_eq!(o.argv, args(&["exportfs", "-R", "-P", "pat", "-d"]));
        assert_eq!(o.perm, 0o666);
        assert_eq!((o.srvname.as_str(), o.path.as_str()), ("boot", "/boot"));
        let o = parse(&args(&["-dR", "-e/bin/hexportfs", "-p644", "x", "/"])).unwrap();
        assert_eq!(o.argv, args(&["exportfs", "-d", "-R"]));
        assert_eq!((o.ename.as_str(), o.perm), ("/bin/hexportfs", 0o644));
        assert_eq!(parse(&args(&["x", "/"])).unwrap().perm, 0o600);
    }

    #[test]
    fn bad_command_lines_are_refused() {
        for bad in [&["x"][..], &["a", "b", "c"], &["-z", "x", "/"], &["-p", "9", "x", "/"], &["-p"]] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_rooted_name_is_posted_where_it_says() {
        assert_eq!(post_path("boot"), "/srv/boot");
        assert_eq!(post_path("/srv/x.y"), "/srv/x.y");
        assert_eq!(post_path("#s/z"), "/srv/#s/z");
    }

    struct Conn {
        reply: Cursor<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Read for Conn {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.reply.read(b)
        }
    }

    impl Write for Conn {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.sent.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Fake {
        reply: Vec<u8>,
        spawned: Option<(String, Vec<String>)>,
        posted: Option<(String, Vec<u8>, u32)>,
    }

    impl SrvfsOs for Fake {
        type Conn = Conn;
        fn spawn(&mut self, ename: &str, argv: &[String]) -> Result<Conn, String> {
            self.spawned = Some((ename.into(), argv.to_vec()));
            Ok(Conn { reply: Cursor::new(self.reply.clone()), sent: Vec::new() })
        }
        fn post(&mut self, path: &str, conn: &Conn, perm: u32) -> Result<(), String> {
            self.posted = Some((path.into(), conn.sent.clone(), perm));
            Ok(())
        }
    }

    #[test]
    fn the_tree_is_named_to_exportfs_and_the_pipe_posted_after_ok() {
        let mut os = Fake { reply: b"OK".to_vec(), ..Fake::default() };
        let o = parse(&args(&["-R", "-p", "640", "boot", "/boot"])).unwrap();
        run(&o, &mut os).unwrap();
        assert_eq!(os.spawned, Some(("/bin/exportfs".into(), args(&["exportfs", "-R"]))));
        assert_eq!(os.posted, Some(("/srv/boot".into(), b"/boot".to_vec(), 0o640)));
    }

    #[test]
    fn nothing_is_posted_unless_exportfs_says_ok() {
        for reply in [&b"chdir(5:\"/nope\"): not found\n"[..], b"", b"O"] {
            let mut os = Fake { reply: reply.to_vec(), ..Fake::default() };
            let err = run(&parse(&args(&["x", "/nope"])).unwrap(), &mut os).unwrap_err();
            assert!(err.starts_with("not OK"), "{err}");
            assert_eq!(os.posted, None);
        }
    }
}
