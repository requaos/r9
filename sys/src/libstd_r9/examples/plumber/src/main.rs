//! `plumber [-f] [-p plumbfile]`: read the rules, post and mount the
//! plumber's file server on `/mnt/plumb`, and return; the server serves on.
//! With `-f` the process itself posts `/srv/plumb.$user.$pid` and serves in
//! the foreground (the resident supervisor's daemon form).

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use plumber::Rules;

struct Cli {
    file: Option<String>,
    foreground: bool,
}

fn error(msg: &str) -> ! {
    eprintln!("plumber: {msg}");
    exit(b"error")
}

#[cfg(target_os = "r9")]
fn exit(msg: &[u8]) -> ! {
    std::os::r9::exit(msg)
}

#[cfg(not(target_os = "r9"))]
fn exit(_msg: &[u8]) -> ! {
    std::process::exit(1)
}

/// ARGBEGIN with `-p file` and `-f` (foreground); other flags are passed over.
fn parse_cli(args: &[String]) -> Cli {
    let mut cli = Cli { file: None, foreground: false };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if !a.starts_with('-') || a.len() < 2 {
            break;
        }
        if a == "--" {
            break;
        }
        let flags: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < flags.len() {
            match flags[j] {
                'p' => {
                    let rest: String = flags[j + 1..].iter().collect();
                    if !rest.is_empty() {
                        cli.file = Some(rest);
                    } else if i + 1 < args.len() {
                        i += 1;
                        cli.file = Some(args[i].clone());
                    }
                    break;
                }
                'f' => cli.foreground = true,
                _ => {}
            }
            j += 1;
        }
        i += 1;
    }
    cli
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = r9_9p::post::split_child(&args);
    let cli = parse_cli(args);
    let (Ok(user), Ok(home)) = (std::env::var("user"), std::env::var("home")) else {
        error("can't initialize $user or $home: not set")
    };
    let file = cli.file.unwrap_or_else(|| format!("{home}/lib/plumbing"));
    let data = match std::fs::read(&file) {
        Ok(data) => data,
        Err(err) => error(&format!("can't open rules file {file}: {err}")),
    };
    let mut rules = Rules::new();
    rules.printerrors = child.is_none();
    if rules.readrules(&file, data).is_err() {
        error("parse error");
    }
    rules.printerrors = false;
    match child {
        Some(child) => serve(&child, rules, &user),
        None if cli.foreground => {
            if let Err(err) = serve_foreground(&user, rules) {
                error(&err);
            }
        }
        None => start(&user, &file),
    }
}

/// Foreground supervisor form: post `/srv/plumb.$user.$pid` and serve on
/// the posted pipe in this process until stopped.
#[cfg(target_os = "r9")]
fn serve_foreground(user: &str, rules: Rules) -> Result<(), String> {
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::post_service;

    let (server, client) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
    let client = OwnedFd::from(client);
    let srvname = format!("plumb.{user}.{}", std::process::id());
    let _posting = post_service(&srvname, client.as_fd())
        .map_err(|e| format!("post /srv/{srvname}: {e}"))?;
    let mut conn = std::fs::File::from(OwnedFd::from(server));
    let mut fsys = plumber::Fsys::new(rules, user, Box::new(execproc));
    plumber::serve(&mut conn, &mut fsys).map_err(|e| format!("serve: {e}"))
}

#[cfg(not(target_os = "r9"))]
fn serve_foreground(_user: &str, _rules: Rules) -> Result<(), String> {
    Err("foreground plumber is r9-only".into())
}

/// `startfsys`'s caller half: `$plumbsrv`, then the server re-run with
/// the rules file, posting its entry (held, `ORCLOSE`, 0600, as the
/// donor's `create`), and the mount on `/mnt/plumb`.
fn start(user: &str, file: &str) {
    use r9_9p::postmount::{MREPL, Post, Posting, start};
    let srvname = format!("plumb.{user}.{}", std::process::id());
    if let Err(err) = std::fs::write("/env/plumbsrv", format!("/srv/{srvname}")) {
        error(&format!("can't write $plumbsrv: {err}"));
    }
    let post = Post::new(Some(&srvname), Some("/mnt/plumb"), MREPL).posting(Posting::Held(0o600));
    if let Err(err) = start(&post, &[], &["-p".to_string(), file.to_string()]) {
        error(&err);
    }
}

fn serve(child: &r9_9p::post::Child, rules: Rules, user: &str) {
    let mut fsys = plumber::Fsys::new(rules, user, Box::new(execproc));
    let served = r9_9p::postmount::serve_child(child, |conn| plumber::serve(conn, &mut fsys));
    if let Err(err) = served {
        error(&err);
    }
}

/// `execproc`: the command with `/dev/null` for input. Its output is the
/// plumber's error stream: the server's own output is the posted end.
fn execproc(argv: Vec<Vec<u8>>) {
    use std::process::{Command, Stdio};
    let argv: Vec<String> =
        plumber::stackargv(argv).iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    let Some(arg0) = argv.first() else { return };
    for program in plumber::exec_candidates(arg0) {
        let stdout = {
            use std::os::fd::AsFd;
            match std::io::stderr().as_fd().try_clone_to_owned() {
                Ok(fd) => Stdio::from(std::fs::File::from(fd)),
                Err(_) => Stdio::null(),
            }
        };
        let spawned =
            Command::new(&program).args(&argv[1..]).stdin(Stdio::null()).stdout(stdout).spawn();
        if spawned.is_ok() {
            return;
        }
    }
}
