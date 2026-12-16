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

use paqfs::PaqFs;
use paqfs::image::Archive;
use r9_9p::postmount::{self, Post, Posting};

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
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = postmount::split_child(&argv);
    if let Err(error) = run(child, args) {
        eprintln!("paqfs: {error}");
        usage();
    }
}

fn run(child: Option<postmount::Child>, args: &[String]) -> Result<(), String> {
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
        return postmount::serve_stdio(|conn| r9_9p::serve(conn, &mut fs));
    }
    if let Some(child) = child {
        return postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
    }
    drop(fs);
    postmount::start(&options.post(), &[], args)
}

impl Options {
    /// paqfs.c: mounted `MREPL|MCREATE`, posted `create(OWRITE, 0666)` by
    /// the caller and closed, so the entry outlives the server.
    fn post(&self) -> Post {
        let flags = postmount::MREPL | postmount::MCREATE;
        Post::new(self.srvname.as_deref(), self.mtpt.as_deref(), flags)
            .posting(Posting::Lasting(0o666))
    }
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
        let post = parse(&args(&["-p", "a.paq"])).unwrap().post();
        assert_eq!(post.posting, Posting::Lasting(0o666));
        assert_eq!(post.child().marker(), "--child");
    }
}
