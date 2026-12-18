//! `upas/fs [-bdlnps] [-f mboxfile] [-m mountpoint]`: the mailbox tree
//! served on a pipe and mounted `MREPL` on `/mail/fs`, or with `-s`
//! posted as `/srv/upasfs.<user>` and not mounted (upas/fs/fs.c).  The
//! mailbox is `-f`'s, or `/mail/box/<user>/mbox` unless `-n`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use r9_9p::postmount::{self, MREPL, Post, Posting};

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    mboxfile: Option<String>,
    mntpt: Option<String>,
    srvpost: bool,
    nodflt: bool,
}

fn usage() -> ! {
    eprintln!("usage: upas/fs [-bdlnps] [-f mboxfile] [-m mountpoint]");
    std::process::exit(2);
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|arg| arg == "--version") {
        println!("upas phase-12");
        return;
    }
    let (child, args) = postmount::split_child(&argv);
    let Ok(options) = parse(args) else { usage() };
    if let Err(err) = run(child, &options, args) {
        eprintln!("upas/fs: {err}");
        std::process::exit(1);
    }
}

fn run(child: Option<postmount::Child>, options: &Options, args: &[String]) -> Result<(), String> {
    let user = user();
    let mut fs = upas::MailFs::new();
    if let Some(path) = mbox(options, &user) {
        match fs.load_mbox(&path) {
            Ok(()) => {}
            // the default mailbox may not exist yet: serve it empty
            Err(_) if options.mboxfile.is_none() => {}
            Err(e) => return Err(format!("opening {path}: {e}")),
        }
    }
    match child {
        Some(child) => postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => postmount::start(&post(options, &user), &[], args),
    }
}

fn parse(args: &[String]) -> Result<Options, ()> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        let letters = argument.strip_prefix('-').filter(|l| !l.is_empty()).ok_or(())?;
        for (at, letter) in letters.char_indices() {
            match letter {
                'b' | 'd' | 'l' | 'p' => {}
                'n' => options.nodflt = true,
                's' => options.srvpost = true,
                'f' | 'm' => {
                    let attached = &letters[at + 1..];
                    let value = if !attached.is_empty() {
                        attached.to_string()
                    } else {
                        index += 1;
                        args.get(index).cloned().ok_or(())?
                    };
                    if letter == 'f' {
                        options.mboxfile = Some(value);
                    } else {
                        options.mntpt = Some(value);
                    }
                    break;
                }
                _ => return Err(()),
            }
        }
        index += 1;
    }
    Ok(options)
}

fn mbox(options: &Options, user: &str) -> Option<String> {
    match &options.mboxfile {
        Some(path) => Some(path.clone()),
        None if options.nodflt => None,
        None => Some(format!("/mail/box/{user}/mbox")),
    }
}

/// fs.c's choice: post `/srv/upasfs.<user>` with `-s`, else mount
/// `MREPL` on `-m`'s mount point or `/mail/fs`.
fn post(options: &Options, user: &str) -> Post {
    if options.srvpost {
        // fs.c post(): create(OWRITE, 0600), closed, so the entry stays.
        let srvname = format!("upasfs.{user}");
        Post::new(Some(&srvname), None, MREPL).posting(Posting::Lasting(0o600))
    } else {
        Post::new(None, Some(options.mntpt.as_deref().unwrap_or("/mail/fs")), MREPL)
    }
}

fn user() -> String {
    std::env::var("user")
        .ok()
        .or_else(|| std::fs::read_to_string("/dev/user").ok())
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "none".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn the_donor_defaults() {
        let o = parse(&args(&[])).unwrap();
        assert_eq!(post(&o, "glenda"), Post::new(None, Some("/mail/fs"), MREPL));
        assert_eq!(mbox(&o, "glenda").as_deref(), Some("/mail/box/glenda/mbox"));
        let o = parse(&args(&["-s"])).unwrap();
        let lasting =
            Post::new(Some("upasfs.glenda"), None, MREPL).posting(Posting::Lasting(0o600));
        assert_eq!(post(&o, "glenda"), lasting);
        let o = parse(&args(&["-m", "/n/mail", "-f", "/tmp/box"])).unwrap();
        assert_eq!(post(&o, "u"), Post::new(None, Some("/n/mail"), MREPL));
        assert_eq!(mbox(&o, "u").as_deref(), Some("/tmp/box"));
        let o = parse(&args(&["-np"])).unwrap();
        assert_eq!(mbox(&o, "u"), None);
        assert!(parse(&args(&["-z"])).is_err());
        assert!(parse(&args(&["operand"])).is_err());
        assert!(parse(&args(&["-f"])).is_err());
    }

    #[test]
    fn the_host_refuses_rather_than_reading_9p_from_stdin() {
        let o = parse(&args(&["-n"])).unwrap();
        let err = run(None, &o, &[]).unwrap_err();
        assert!(err.contains("-i") || err.contains("r9"), "{err}");
    }
}
