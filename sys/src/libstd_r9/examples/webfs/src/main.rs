//! `webfs [-i] [-m <mtpt>] [-s <srvname>] [-A <useragent>]`

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use r9_9p::postmount::{self, Post, Posting};
use webfs::WebFs;

fn usage() -> ! {
    eprintln!("usage: webfs [-i] [-m mtpt] [-s srvname] [-A useragent]");
    std::process::exit(2);
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Options {
    stdio: bool,
    srvname: Option<String>,
    mtpt: Option<String>,
    useragent: Option<String>,
}

impl Options {
    fn post(&self) -> Post {
        let flags = postmount::MREPL | postmount::MCREATE;
        Post::new(self.srvname.as_deref(), self.mtpt.as_deref(), flags)
            .posting(Posting::Lasting(0o666))
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = postmount::split_child(&argv);
    if let Err(error) = run(child, &args) {
        eprintln!("webfs: {error}");
        usage();
    }
}

fn run(child: Option<postmount::Child>, args: &[String]) -> Result<(), String> {
    let options = parse(args)?;
    let mut fs = WebFs::new(options.useragent.as_deref());
    if options.stdio {
        return postmount::serve_stdio(|conn| r9_9p::serve(conn, &mut fs));
    }
    if let Some(child) = child {
        return postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
    }
    if let Some(name) = options.srvname.as_deref() {
        return serve_posted(fs, &options, name);
    }
    drop(fs);
    postmount::start(&options.post(), &[], args)
}

/// A named service stays this process: the supervisor unit tracks its PID,
/// a term note ends it, and the held `/srv/<name>` entry goes with it.  The
/// detached `postmount::start` shape remains for `-m` without `-s`, where a
/// shell's fork shares the mount and expects the launcher to return.
#[cfg(target_os = "r9")]
fn serve_posted(fs: WebFs, options: &Options, srvname: &str) -> Result<(), String> {
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount};
    use std::path::Path;
    use std::time::Duration;

    let post = options.post();
    let (server_end, client_end) = std::io::pipe().map_err(|error| format!("pipe: {error}"))?;
    let client_end = OwnedFd::from(client_end);
    let mut conn = std::fs::File::from(OwnedFd::from(server_end));
    let posting = r9_9p::post::post(
        srvname,
        client_end.as_fd(),
        postmount::Posting::Held(post.posting.mode()),
    )
    .map_err(|error| format!("post /srv/{srvname}: {error}"))?
    .ok_or_else(|| format!("post /srv/{srvname}: the entry was not held"))?;
    let mut flags = MountFlags::MREPL;
    if post.flags & postmount::MBEFORE != 0 {
        flags |= MountFlags::MBEFORE;
    }
    if post.flags & postmount::MAFTER != 0 {
        flags |= MountFlags::MAFTER;
    }
    if post.flags & postmount::MCREATE != 0 {
        flags |= MountFlags::MCREATE;
    }
    let mut fs = fs;
    let server = std::thread::Builder::new()
        .name("webfs-9p".into())
        .spawn(move || {
            let _ = r9_9p::serve(&mut conn, &mut fs);
        })
        .map_err(|error| format!("thread: {error}"))?;
    if let Some(mtpt) = post.mtpt.as_deref() {
        mount(client_end.as_fd(), None, Path::new(mtpt), flags, "")
            .map_err(|error| format!("mount {mtpt}: {error}"))?;
    }
    let _keep = (posting, client_end);
    while !server.is_finished() {
        std::thread::sleep(Duration::from_millis(100));
    }
    server.join().map_err(|_| "9P server thread panicked".to_string())
}

#[cfg(not(target_os = "r9"))]
fn serve_posted(_fs: WebFs, _options: &Options, _srvname: &str) -> Result<(), String> {
    Err("posting webfs is an r9 target's".into())
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            index += 1;
            if index != args.len() {
                return Err("webfs takes no operands".into());
            }
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            return Err(format!("webfs takes no operands: {argument}"));
        }
        let letters: Vec<char> = argument[1..].chars().collect();
        let mut at = 0;
        while at < letters.len() {
            let letter = letters[at];
            match letter {
                'i' => options.stdio = true,
                'm' | 's' | 'A' => {
                    let attached: String = letters[at + 1..].iter().collect();
                    let value = if !attached.is_empty() {
                        Some(attached)
                    } else if letter == 's' {
                        if index + 1 < args.len() && !args[index + 1].starts_with('-') {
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
                        'm' => {
                            options.mtpt = Some(value.ok_or("option -m requires an argument")?)
                        }
                        'A' => {
                            options.useragent =
                                Some(value.ok_or("option -A requires an argument")?)
                        }
                        's' => {
                            options.srvname = Some(value.unwrap_or_else(|| "webfs".into()))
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
        options.mtpt = Some("/mnt/web".into());
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn default_mountpoint_and_flags_parse() {
        let o = parse(&args(&[])).unwrap();
        assert_eq!(o.mtpt.as_deref(), Some("/mnt/web"));
        assert!(o.srvname.is_none());
        let o = parse(&args(&["-m", "/n/web", "-s", "web", "-A", "ua/1"])).unwrap();
        assert_eq!(o.mtpt.as_deref(), Some("/n/web"));
        assert_eq!(o.srvname.as_deref(), Some("web"));
        assert_eq!(o.useragent.as_deref(), Some("ua/1"));
        let o = parse(&args(&["-i"])).unwrap();
        assert!(o.stdio);
        assert!(o.mtpt.is_none());
        assert!(parse(&args(&["-z"])).is_err());
        assert!(parse(&args(&["-m"])).is_err());
        assert!(parse(&args(&["operand"])).is_err());
        let post = parse(&args(&["-s", "web"])).unwrap().post();
        assert_eq!(post.srvname.as_deref(), Some("web"));
        assert!(post.mtpt.is_none());
    }
}
