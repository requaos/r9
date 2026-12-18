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
    drop(fs);
    postmount::start(&options.post(), &[], args)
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
