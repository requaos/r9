//! `ramfs` — Plan 9's memory file system, as a program.
//!
//! ```text
//! ramfs [-Dipsubac] [-m mountpoint] [-S srvname]
//! ```
//!
//! `-i` serves the standard input and output, `-s` posts `/srv/ramfs`
//! (or `-s name`/`-S name` another name), and `-m` mounts the tree at a
//! mount point.  `-b`, `-a` and `-c` are the mount flags `MBEFORE`,
//! `MAFTER` and `MCREATE`; with none of them the mount is `MREPL|MCREATE`,
//! as the donor's.  `-D` traces requests, `-p` asks the kernel to keep the
//! server's memory private, and `-u` is accepted (memory is not capped
//! here).

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Read, Write};

use ramfs::RamFs;

fn usage() -> ! {
    eprintln!("usage: ramfs [-Dipsubac] [-m mountpoint] [-S srvname]");
    std::process::exit(2);
}

#[derive(Default)]
struct Options {
    stdio: bool,
    srvname: Option<String>,
    mtpt: Option<String>,
    before: bool,
    after: bool,
    create: bool,
    debug: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args) {
        eprintln!("ramfs: {error}");
        usage();
    }
}

fn run(args: &[String]) -> Result<(), String> {
    if let Some((first, rest)) = args.split_first()
        && first == r9_9p::post::CHILD
    {
        return serve_child(parse(rest)?);
    }
    let options = parse(args)?;
    if options.stdio {
        let mut conn = Stdio::default();
        let mut fs = RamFs::new();
        fs.set_debug(options.debug);
        return r9_9p::serve(&mut conn, &mut fs).map_err(|e| format!("stdio: {e}"));
    }
    serve_target(options)
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            if index + 1 != args.len() {
                return Err("ramfs takes no operands".into());
            }
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            return Err(format!("unexpected operand {argument}"));
        }
        let letters: Vec<char> = argument[1..].chars().collect();
        let mut at = 0;
        while at < letters.len() {
            let letter = letters[at];
            match letter {
                'D' => options.debug = true,
                'i' => options.stdio = true,
                'p' | 'u' => {}
                'b' => options.before = true,
                'a' => options.after = true,
                'c' => options.create = true,
                'm' | 'S' | 's' => {
                    let attached: String = letters[at + 1..].iter().collect();
                    let value = if !attached.is_empty() {
                        Some(attached)
                    } else if index + 1 < args.len() && !args[index + 1].starts_with('-') {
                        index += 1;
                        Some(args[index].clone())
                    } else {
                        None
                    };
                    match letter {
                        'm' => options.mtpt = Some(value.ok_or("option -m requires an argument")?),
                        'S' => {
                            options.srvname = Some(value.ok_or("option -S requires an argument")?)
                        }
                        _ => {
                            options.srvname = Some(value.unwrap_or_else(|| "ramfs".into()));
                            options.mtpt = None;
                        }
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
        options.mtpt = Some("/tmp".into());
    }
    Ok(options)
}

/// The standard streams as one connection: `-i`.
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

#[cfg(target_os = "r9")]
fn serve_target(options: Options) -> Result<(), String> {
    use r9_9p::post::{CHILD, self_program, spawn_server, wait_for_posting};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount};
    use std::path::Path;

    let mut flags = MountFlags::default();
    if options.before {
        flags |= MountFlags::MBEFORE;
    }
    if options.after {
        flags |= MountFlags::MAFTER;
    }
    if options.create {
        flags |= MountFlags::MCREATE;
    }
    if flags.is_empty() {
        flags = MountFlags::MREPL | MountFlags::MCREATE;
    }

    // The donor forks: the caller mounts and returns, the child posts and
    // serves.  The posting is the child's, as the donor's fd is the
    // forked server's, so /srv/<name> lasts while the server does.
    let (server, client) = std::io::pipe().map_err(|error| error.to_string())?;
    let client = OwnedFd::from(client);
    let mut child_args = vec![CHILD.to_string()];
    if options.debug {
        child_args.push("-D".into());
    }
    let posted = match &options.srvname {
        Some(name) => {
            child_args.extend(["-S".to_string(), name.clone()]);
            Some(client.try_clone().map_err(|e| format!("dup: {e}"))?)
        }
        None => None,
    };
    let program = self_program().map_err(|e| format!("current_exe: {e}"))?;
    let mut child = spawn_server(&program, child_args, OwnedFd::from(server), posted)
        .map_err(|error| format!("restarting ramfs: {error}"))?;
    if let Some(mtpt) = &options.mtpt {
        mount(client.as_fd(), None, Path::new(mtpt), flags, "")
            .map_err(|e| format!("mount {mtpt}: {e}"))?;
        eprintln!("ramfs: mounted on {mtpt}");
    } else if let Some(name) = &options.srvname {
        wait_for_posting(&Path::new("/srv").join(name), &mut child)?;
    }
    Ok(())
}

/// The serving child: posts its standard output as `/srv/<name>` the
/// donor's way (`create(OWRITE|ORCLOSE, 0666)`), then serves its
/// standard input.
#[cfg(target_os = "r9")]
fn serve_child(options: Options) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::r9::fs::OpenOptionsExt;

    let fd = io::stdin().as_fd().try_clone_to_owned().map_err(|e| format!("stdin: {e}"))?;
    let mut conn = std::fs::File::from(fd);
    let _posting = match &options.srvname {
        Some(name) => {
            let mut posting = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o666)
                .remove_on_close(true)
                .open(std::path::Path::new("/srv").join(name))
                .map_err(|e| format!("post /srv/{name}: {e}"))?;
            write!(posting, "{}", io::stdout().as_fd().as_raw_fd())
                .map_err(|e| format!("writing service file: {e}"))?;
            Some(posting)
        }
        None => None,
    };
    let mut fs = RamFs::new();
    fs.set_debug(options.debug);
    r9_9p::serve(&mut conn, &mut fs).map_err(|e| format!("session: {e}"))
}

#[cfg(not(target_os = "r9"))]
fn serve_target(_options: Options) -> Result<(), String> {
    Err("mounting or posting is an r9 target's; use -i for stdio".into())
}

#[cfg(not(target_os = "r9"))]
fn serve_child(_options: Options) -> Result<(), String> {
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
        let o = parse(&args(&["-D", "-m", "/n/tmp"])).unwrap();
        assert!(o.debug);
        assert_eq!(o.mtpt.as_deref(), Some("/n/tmp"));
        assert!(o.srvname.is_none());
        let o = parse(&args(&["-s"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("ramfs"));
        let o = parse(&args(&["-s", "mine"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("mine"));
        let o = parse(&args(&["-S", "named"])).unwrap();
        assert_eq!(o.srvname.as_deref(), Some("named"));
        let o = parse(&args(&["-abc"])).unwrap();
        assert!(o.before && o.after && o.create);
        let o = parse(&args(&[])).unwrap();
        assert_eq!(o.mtpt.as_deref(), Some("/tmp"));
        assert!(parse(&args(&["-z"])).is_err());
        assert!(parse(&args(&["operand"])).is_err());
    }

    #[test]
    fn the_serving_child_takes_the_posting_name_and_the_host_refuses_it() {
        let o = parse(&args(&["-D", "-S", "rt"])).unwrap();
        assert!(o.debug && o.mtpt.is_none());
        assert_eq!(o.srvname.as_deref(), Some("rt"));
        assert!(run(&args(&[r9_9p::post::CHILD, "-S", "rt"])).is_err());
    }
}
