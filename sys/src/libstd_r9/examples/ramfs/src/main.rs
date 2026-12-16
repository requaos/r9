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

use r9_9p::postmount;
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
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = postmount::split_child(&argv);
    if let Err(error) = run(child, args) {
        eprintln!("ramfs: {error}");
        usage();
    }
}

fn run(child: Option<postmount::Child>, args: &[String]) -> Result<(), String> {
    let options = parse(args)?;
    let mut fs = RamFs::new();
    fs.set_debug(options.debug);
    if let Some(child) = child {
        return postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
    }
    if options.stdio {
        return postmount::serve_stdio(|conn| r9_9p::serve(conn, &mut fs));
    }
    postmount::start(&options.post(), &[], args)
}

impl Options {
    /// The donor's flags: `MREPL|MCREATE` unless `-b`, `-a` or `-c`; its
    /// posting `create(OWRITE|ORCLOSE, 0666)`, held by the server (H20.3).
    fn post(&self) -> postmount::Post {
        let mut flags = postmount::MREPL;
        if self.before {
            flags |= postmount::MBEFORE;
        }
        if self.after {
            flags |= postmount::MAFTER;
        }
        if self.create {
            flags |= postmount::MCREATE;
        }
        if flags == postmount::MREPL {
            flags = postmount::MREPL | postmount::MCREATE;
        }
        postmount::Post::new(self.srvname.as_deref(), self.mtpt.as_deref(), flags)
            .posting(postmount::Posting::Held(0o666))
    }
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
        let world = postmount::Posting::Held(0o666);
        let post = parse(&args(&[])).unwrap().post();
        assert_eq!(post, postmount::Post::new(None, Some("/tmp"), 4).posting(world));
        let o = parse(&args(&["-b", "-S", "r", "-m", "/n/r"])).unwrap();
        let post = postmount::Post::new(Some("r"), Some("/n/r"), postmount::MBEFORE);
        assert_eq!(o.post(), post.posting(world));
        assert_eq!(o.post().child().marker(), "--child=666/r");
        assert!(parse(&args(&["-i"])).unwrap().stdio);
        assert!(parse(&args(&["operand"])).is_err());
    }
}
