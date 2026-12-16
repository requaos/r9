//! `paqfs` — serve a `mkpaqfs` archive over 9P2000.
//!
//! ```text
//! paqfs [-disvq] [-c cachesize] [-M mesgsize] [-m mtpt]
//!       [-s [srvname]] archive.paq
//! ```
//!
//! `-i` serves standard input and output, `-s` posts a service (default
//! `paqfs`, or the name after it), `-m` mounts at a mount point (default
//! `/n/paq`), and `-p` both posts and mounts.  `-v` verifies the
//! trailer's SHA-1, `-d` traces, and `-q` is accepted for the donor's
//! quiet archive banner (this server prints none).  As the donor, the
//! caller starts a detached server, mounts or posts it, and exits.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Read, Write};

use paqfs::PaqFs;
use paqfs::image::Archive;

fn usage() -> ! {
    eprintln!(
        "usage: paqfs [-disvq] [-c cachesize] [-M mesgsize] [-m mtpt]\n\
         \x20             [-s [srvname]] archive.paq"
    );
    std::process::exit(2);
}

#[derive(Default)]
struct Options {
    stdio: bool,
    srvname: Option<String>,
    mtpt: Option<String>,
    debug: bool,
    verify: bool,
    archive: Option<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args) {
        eprintln!("paqfs: {error}");
        usage();
    }
}

use r9_9p::post::CHILD;

fn run(args: &[String]) -> Result<(), String> {
    let (child, args) = match args.split_first() {
        Some((first, rest)) if first == CHILD => (true, rest),
        _ => (false, args),
    };
    let options = parse(args)?;
    let path = options.archive.as_deref().ok_or("missing archive")?;
    let file = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let archive = Archive::open_file(file)?;
    if options.verify && !archive.verify_sha1() {
        return Err(format!("{path}: SHA-1 mismatch"));
    }
    let mut fs = PaqFs::open(archive)?;
    fs.set_debug(options.debug);

    if options.stdio {
        let mut conn = Stdio::default();
        return r9_9p::serve(&mut conn, &mut fs).map_err(|e| format!("stdio: {e}"));
    }
    if child {
        return serve_child(options, fs);
    }
    drop(fs);
    serve_target(options, args)
}


fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            index += 1;
            if let Some(operand) = args.get(index) {
                options.archive = Some(operand.clone());
            }
            index += 1;
            if index != args.len() {
                return Err("paqfs takes one archive".into());
            }
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            if options.archive.replace(argument.clone()).is_some() {
                return Err("paqfs takes one archive".into());
            }
            index += 1;
            continue;
        }
        let letters: Vec<char> = argument[1..].chars().collect();
        let mut at = 0;
        while at < letters.len() {
            let letter = letters[at];
            match letter {
                'd' => options.debug = true,
                'i' => options.stdio = true,
                'v' => options.verify = true,
                'q' | 'a' => {}
                'p' => {
                    options.srvname.get_or_insert_with(|| "paqfs".into());
                    options.mtpt.get_or_insert_with(|| "/n/paq".into());
                }
                's' | 'S' | 'm' | 'c' | 'M' => {
                    let attached: String = letters[at + 1..].iter().collect();
                    let value = if !attached.is_empty() {
                        Some(attached)
                    } else if letter == 's' {
                        // `-s name archive`: a value only when an archive
                        // still follows it; bare `-s` keeps the default.
                        if index + 2 < args.len() && !args[index + 1].starts_with('-') {
                            index += 1;
                            Some(args[index].clone())
                        } else {
                            None
                        }
                    } else if index + 1 < args.len() {
                        index += 1;
                        Some(args[index].clone())
                    } else {
                        None
                    };
                    match letter {
                        's' => {
                            options.srvname = Some(value.unwrap_or_else(|| "paqfs".into()));
                        }
                        'S' => {
                            options.srvname = Some(value.ok_or("option -S requires an argument")?)
                        }
                        'm' => options.mtpt = Some(value.ok_or("option -m requires an argument")?),
                        'c' | 'M' => {
                            let _ = value.ok_or("option requires an argument")?;
                        }
                        _ => unreachable!(),
                    }
                    break;
                }
                other => return Err(format!("unknown option -{other}")),
            }
            at += 1;
        }
        index += 1;
    }
    if !options.stdio && options.srvname.is_none() && options.mtpt.is_none() {
        options.mtpt = Some("/n/paq".into());
    }
    Ok(options)
}

struct Stdio {
    input: io::Stdin,
    output: io::Stdout,
}

impl Default for Stdio {
    fn default() -> Stdio {
        Stdio { input: io::stdin(), output: io::stdout() }
    }
}

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// The caller's half, as the donor's parent: start the serving child,
/// mount its conversation `MREPL|MCREATE`, and return.  The child is
/// spawned under `RFNAMEG|RFNOTEG`, so it outlives this process.
#[cfg(target_os = "r9")]
fn serve_target(options: Options, args: &[String]) -> Result<(), String> {
    use r9_9p::post::{self_program, spawn_server, wait_for_posting};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount};
    use std::path::Path;

    let srv = options.srvname.as_ref().map(|name| Path::new("/srv").join(name));
    if let Some(srv) = &srv {
        if srv.exists() {
            return Err(format!("post {}: exists", srv.display()));
        }
    }
    let (server, client) = io::pipe().map_err(|e| format!("pipe: {e}"))?;
    let client = OwnedFd::from(client);
    let posted = match srv {
        Some(_) => Some(client.try_clone().map_err(|e| format!("dup: {e}"))?),
        None => None,
    };
    let program = self_program().map_err(|e| format!("current_exe: {e}"))?;
    let child_args = std::iter::once(CHILD.to_string()).chain(args.iter().cloned());
    let mut child = spawn_server(&program, child_args, OwnedFd::from(server), posted)
        .map_err(|e| format!("starting the server: {e}"))?;
    match (&options.mtpt, &srv) {
        // The mount's version and attach wait on the child, which posts first.
        (Some(mtpt), _) => {
            let flags = MountFlags::MREPL | MountFlags::MCREATE;
            mount(client.as_fd(), None, Path::new(mtpt), flags, "")
                .map_err(|e| format!("mount {mtpt}: {e}"))?;
        }
        (None, Some(srv)) => wait_for_posting(srv, &mut child)?,
        (None, None) => {}
    }
    Ok(())
}

/// The serving child: posts the client end on its standard output when
/// named, then serves its standard input until the last client goes.
#[cfg(target_os = "r9")]
fn serve_child(options: Options, mut fs: PaqFs) -> Result<(), String> {
    use std::os::fd::AsFd;
    use std::os::r9::post_service;

    let fd = io::stdin().as_fd().try_clone_to_owned().map_err(|e| format!("stdin: {e}"))?;
    let mut conn = std::fs::File::from(fd);
    let _posting = match &options.srvname {
        Some(name) => Some(
            post_service(name, io::stdout().as_fd())
                .map_err(|e| format!("post /srv/{name}: {e}"))?,
        ),
        None => None,
    };
    r9_9p::serve(&mut conn, &mut fs).map_err(|e| format!("session: {e}"))
}

#[cfg(not(target_os = "r9"))]
fn serve_target(_options: Options, _args: &[String]) -> Result<(), String> {
    Err("mounting or posting is an r9 target's; use -i for stdio".into())
}

#[cfg(not(target_os = "r9"))]
fn serve_child(_options: Options, _fs: PaqFs) -> Result<(), String> {
    Err("serving a child is an r9 target's; use -i for stdio".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn the_donor_flags_parse() {
        let o = parse(&args(&["a.paq"])).unwrap();
        assert_eq!(o.archive.as_deref(), Some("a.paq"));
        assert_eq!(o.mtpt.as_deref(), Some("/n/paq"));
        let o = parse(&args(&["-m", "/mnt", "a.paq"])).unwrap();
        assert_eq!(o.mtpt.as_deref(), Some("/mnt"));
        let o = parse(&args(&["-s", "a.paq"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("paqfs"));
        assert_eq!(o.archive.as_deref(), Some("a.paq"));
        let o = parse(&args(&["-s", "mine", "a.paq"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("mine"));
        assert_eq!(o.archive.as_deref(), Some("a.paq"));
        let o = parse(&args(&["-p", "a.paq"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("paqfs"));
        assert_eq!(o.mtpt.as_deref(), Some("/n/paq"));
        let o = parse(&args(&["-dv", "a.paq"])).unwrap();
        assert!(o.debug && o.verify);
        assert!(parse(&args(&["-z", "a.paq"])).is_err());
        assert!(parse(&args(&["a.paq", "b.paq"])).is_err());
        assert!(parse(&args(&["-m"])).is_err());
    }
}
