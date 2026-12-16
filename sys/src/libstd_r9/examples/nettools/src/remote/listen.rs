//! `aux/listen` and `listen1`: announce on `/net` and run a program for
//! each call with the call on its descriptors 0, 1 and 2 (the donor's
//! cmd/aux/listen.c and cmd/listen1.c over libc's announce.c).
//!
//! The donor forks per call under `RFFDG|RFPROC|RFNOWAIT|RFENVG|RFNAMEG|
//! RFNOTEG`, binds the call's data file over `/dev/cons`, dups it onto
//! 0/1/2, closes the rest and execs.  Here `Command::spawn` is that fork:
//! r9's std forks under `RFFDG|RFNAMEG|RFENVG|RFNOTEG`, closes every
//! descriptor but 0/1/2, and a waiter reaps the child.  The bind needs the
//! child's own name space, so the child is this image again in its
//! [`CALL`] mode, which binds and then execs the service (the way
//! coreutils' mntgen detaches its server).  `aux/listen`'s detached
//! announce loops are this image in [`DIR`] and [`SERVE`] modes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::cli::Args;

/// The donor's `NAMELEN`: a service name's bound.
const NAMELEN: usize = 64;

/// The hidden mode that binds the call's data file over `/dev/cons` and
/// execs the service: `--call <ndir> <bin-retry 0|1> <prog> [args…]`.
pub const CALL: &str = "--call";
/// `aux/listen`'s detached `listendir`: `--dir <protodir> <srvdir>
/// <trusted 0|1> <quiet 0|1> <immutable 0|1> [namespace]`.
pub const DIR: &str = "--dir";
/// One announcement's loop: `--serve <protodir> <srvdir> <dialstring>
/// <quiet 0|1>`.
pub const SERVE: &str = "--serve";

const LISTEN_USAGE: &str =
    "usage: aux/listen [-q] [-n namespace] [-d servdir] [-t trustdir] [proto]";
const LISTEN1_USAGE: &str = "usage: listen1 [-tv] address cmd args...";

// ---------------------------------------------------------------------------
// Dial strings (libc 9sys/announce.c)
// ---------------------------------------------------------------------------

/// `[/netdir/]proto!rest` split into the network directory (`/net` by
/// default) and the address cs is asked about.
pub fn split_netdir(addr: &str) -> Result<(String, String), String> {
    let bang = addr.find('!').ok_or_else(|| format!("bad dial string: {addr}"))?;
    if !addr.starts_with('/') {
        return Ok(("/net".into(), addr.into()));
    }
    let slash = addr[..bang].rfind('/').filter(|&i| i > 0);
    match slash {
        Some(i) => Ok((addr[..i].into(), addr[i + 1..].into())),
        None => Err(format!("bad dial string: {addr}")),
    }
}

/// `identtrans`: no cs, so the clone is `netdir/proto/clone` and the
/// address is what follows the protocol.
pub fn ident_trans(netdir: &str, addr: &str) -> (String, String) {
    let (proto, rest) = addr.split_once('!').unwrap_or((addr, ""));
    (format!("{netdir}/{proto}/clone"), rest.into())
}

/// `nettrans`'s reading of cs's answer, `/net/tcp/clone *!564`: the clone
/// re-rooted at `netdir`, and the address.
pub fn cs_trans(netdir: &str, reply: &str) -> Option<(String, String)> {
    let reply = reply.lines().next()?.trim();
    let (path, naddr) = reply.split_once(' ')?;
    let rel = match path.strip_prefix('/') {
        Some(rest) => rest.split_once('/').map_or(path, |(_, tail)| tail),
        None => path,
    };
    Some((format!("{netdir}/{rel}"), naddr.trim().into()))
}

/// The directory a conversation number names beside `dir`'s:
/// `/net/tcp/3` and `5` give `/net/tcp/5`.
pub fn sibling(dir: &str, number: &str) -> String {
    let base = dir.rsplit_once('/').map_or("", |(base, _)| base);
    format!("{base}/{}", number.trim())
}

/// `nettrans`: ask `netdir/cs`, or translate by identity when there is
/// none.  r9's own cs answered `net!host!port` lines with no clone path;
/// such an answer is taken by identity too.
fn nettrans(addr: &str) -> io::Result<(String, String)> {
    let (netdir, rest) = split_netdir(addr).map_err(io::Error::other)?;
    let Ok(mut cs) = OpenOptions::new().read(true).write(true).open(format!("{netdir}/cs")) else {
        return Ok(ident_trans(&netdir, &rest));
    };
    verb(&mut cs, &rest)?;
    cs.seek(SeekFrom::Start(0))?;
    let mut buf = [0u8; 255];
    let n = cs.read(&mut buf)?;
    if n == 0 {
        return Err(io::Error::other(format!("cs: no translation for {addr}")));
    }
    let reply = String::from_utf8_lossy(&buf[..n]);
    Ok(cs_trans(&netdir, &reply).unwrap_or_else(|| ident_trans(&netdir, &rest)))
}

/// One write, as the donor's `write(ctl, …)`: a ctl verb is never split.
fn verb(file: &mut File, text: &str) -> io::Result<()> {
    let n = file.write(text.as_bytes())?;
    if n != text.len() {
        return Err(io::Error::other(format!("short write of {text:?}")));
    }
    Ok(())
}

/// The conversation number a ctl read answers.
fn number(file: &mut File) -> io::Result<String> {
    let mut buf = [0u8; 32];
    let n = file.read(&mut buf)?;
    let text = String::from_utf8_lossy(&buf[..n]).trim().to_string();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::other(format!("not a conversation number: {text:?}")));
    }
    Ok(text)
}

/// An announced conversation: the clone's descriptor is its ctl, held so
/// the conversation lives (a conversation goes with its last open file).
#[derive(Debug)]
pub struct Announced {
    pub ctl: File,
    pub dir: String,
}

/// `announce(2)`.
pub fn announce(addr: &str) -> io::Result<Announced> {
    let (clone, naddr) = nettrans(addr)?;
    let mut ctl = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&clone)
        .map_err(|e| io::Error::new(e.kind(), format!("announce opening {clone}: {e}")))?;
    let n = number(&mut ctl)?;
    let dir = sibling(&clone, &n);
    verb(&mut ctl, &format!("announce {naddr}"))
        .map_err(|e| io::Error::new(e.kind(), format!("announce writing {clone}: {e}")))?;
    Ok(Announced { ctl, dir })
}

/// `listen(2)`: wait for a call on `dir`; the new conversation's ctl and
/// directory.
pub fn listen(dir: &str) -> io::Result<(File, String)> {
    let path = format!("{dir}/listen");
    let mut nctl = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("listen opening {path}: {e}")))?;
    let n = number(&mut nctl)?;
    Ok((nctl, sibling(dir, &n)))
}

/// `accept(2)`: the call's data file (the verb's answer is ignored, as the
/// donor ignores it: TCP needs no accept).
pub fn accept(nctl: &mut File, ndir: &str) -> io::Result<File> {
    let num = ndir.rsplit('/').next().unwrap_or(ndir);
    let _ = verb(nctl, &format!("accept {num}"));
    OpenOptions::new().read(true).write(true).open(format!("{ndir}/data"))
}

/// `reject(2)`.
pub fn reject(nctl: &mut File, ndir: &str, cause: &str) {
    let num = ndir.rsplit('/').next().unwrap_or(ndir);
    let _ = verb(nctl, &format!("reject {num} {cause}"));
}

/// The first line of a conversation file, `""` when it cannot be read.
fn read_line(path: &str) -> String {
    let mut text = String::new();
    if let Ok(mut f) = File::open(path) {
        let mut buf = [0u8; 3 * NAMELEN + 4];
        if let Ok(n) = f.read(&mut buf) {
            text = String::from_utf8_lossy(&buf[..n]).into_owned();
        }
    }
    text.lines().next().unwrap_or("").to_string()
}

/// `remoteaddr`: the host part of `dir/remote`.
pub fn remote_host(dir: &str) -> String {
    let remote = read_line(&format!("{dir}/remote"));
    remote.split('!').next().unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------
// aux/listen's service directory
// ---------------------------------------------------------------------------

/// `getserv`: the service a call is for, `<proto><port>` from its local
/// address (`login` when it names none).  A name with a `/`, a leading
/// `.`, or too long for the donor's buffers is refused.
pub fn service_name(proto: &str, local: &str) -> Option<String> {
    let local = local.lines().next().unwrap_or("");
    let serv = local.split_once('!').map_or("login", |(_, s)| s);
    if serv.len() + proto.len() >= NAMELEN || serv.contains('/') || serv.starts_with('.') {
        return None;
    }
    Some(format!("{proto}{serv}"))
}

/// One entry of the service directory as `scandir` sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub len: u64,
}

/// `scandir`'s verdict on one entry: announce `protodir!*!<port>`, or (a
/// zero-length file, the donor's way of disabling a service with a bind)
/// drop it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    Add(String),
    Del(String),
}

pub fn scan_entries(proto: &str, protodir: &str, entries: &[Entry]) -> Vec<Scan> {
    entries
        .iter()
        .filter(|e| !e.dir)
        .filter_map(|e| {
            let port = e.name.strip_prefix(proto)?;
            let a = format!("{protodir}!*!{port}");
            Some(if e.len == 0 { Scan::Del(a) } else { Scan::Add(a) })
        })
        .collect()
}

/// The service directory's entries; none when it cannot be read.
pub fn service_entries(dir: &str) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some(Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                dir: meta.is_dir(),
                len: meta.len(),
            })
        })
        .collect()
}

/// `findserv`: the program for the call on `ndir`, `None` when the
/// service is unknown or its file is empty.  The service name comes back
/// either way, for the log.
pub fn findserv(proto: &str, ndir: &str, srvdir: &str) -> (Option<String>, String) {
    let Some(serv) = service_name(proto, &read_line(&format!("{ndir}/local"))) else {
        return (None, String::new());
    };
    let prog = format!("{srvdir}/{serv}");
    let live = std::fs::metadata(&prog).is_ok_and(|m| m.len() > 0);
    (live.then_some(prog), serv)
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// `aux/listen`'s flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenOpts {
    pub servdir: Option<String>,
    pub trustdir: Option<String>,
    pub namespace: Option<String>,
    pub quiet: bool,
    pub immutable: bool,
    /// The protocol directory as given (`tcp`, `/net.alt/tcp`).
    pub protodir: String,
    /// Its last element: the prefix of the service files.
    pub proto: String,
}

impl ListenOpts {
    pub fn parse(args: &[String]) -> Result<ListenOpts, String> {
        let a = Args::parse(args, "dtn")?;
        if let Some(bad) = a.operands.first().filter(|o| o.starts_with('-') && o.len() > 1) {
            return Err(format!("unknown flag {bad}"));
        }
        let mut servdir = a.value('d').map(String::from);
        let trustdir = a.value('t').map(String::from);
        if servdir.is_none() && trustdir.is_none() {
            servdir = Some("/bin/service".into());
        }
        for dir in servdir.iter().chain(trustdir.iter()) {
            if dir.len() + NAMELEN > 5 * NAMELEN {
                return Err("service directory too long".into());
            }
        }
        let protodir = match a.operands.as_slice() {
            [] => "tcp".to_string(),
            [p] => p.clone(),
            _ => return Err(LISTEN_USAGE.into()),
        };
        let proto = protodir.rsplit('/').next().unwrap_or(&protodir).to_string();
        Ok(ListenOpts {
            servdir,
            trustdir,
            namespace: a.value('n').map(String::from),
            quiet: a.has('q'),
            immutable: a.has('i'),
            protodir,
            proto,
        })
    }
}

/// `listen1`'s flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen1Opts {
    pub trusted: bool,
    pub verbose: bool,
    pub address: String,
    pub command: Vec<String>,
}

impl Listen1Opts {
    pub fn parse(args: &[String]) -> Result<Listen1Opts, String> {
        let a = Args::parse(args, "")?;
        if let Some(unknown) = flags_of(args).into_iter().find(|&c| c != 't' && c != 'v') {
            return Err(format!("unknown flag -{unknown}\n{LISTEN1_USAGE}"));
        }
        if a.operands.len() < 2 {
            return Err(LISTEN1_USAGE.into());
        }
        Ok(Listen1Opts {
            trusted: a.has('t'),
            verbose: a.has('v'),
            address: a.operands[0].clone(),
            command: a.operands[1..].to_vec(),
        })
    }
}

/// The boolean flags before the first operand.
fn flags_of(args: &[String]) -> Vec<char> {
    let mut out = Vec::new();
    for arg in args {
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
        out.extend(arg[1..].chars());
    }
    out
}

/// The hidden mode `args` asks for, and the rest.
fn hidden(args: &[String]) -> Option<(&str, &[String])> {
    let first = args.first()?.as_str();
    [CALL, DIR, SERVE].contains(&first).then(|| (first, &args[1..]))
}

fn flag(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `aux/listen`: start a detached loop per service directory and return.
pub fn cmd_listen(args: &[String], stderr: &mut dyn Write) -> i32 {
    if let Some((mode, rest)) = hidden(args) {
        return target::hidden("listen", mode, rest, stderr);
    }
    let opts = match ListenOpts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "{e}");
            return 2;
        }
    };
    if !opts.quiet {
        log(stderr, &format!("started on {}", opts.protodir));
    }
    for (dir, trusted) in [(&opts.servdir, false), (&opts.trustdir, true)] {
        let Some(dir) = dir else { continue };
        let mut mode = vec![
            DIR.to_string(),
            opts.protodir.clone(),
            dir.clone(),
            flag(trusted).into(),
            flag(opts.quiet).into(),
            flag(opts.immutable).into(),
        ];
        mode.extend(opts.namespace.clone());
        if let Err(e) = target::detach("listen", &mode) {
            let _ = writeln!(stderr, "listen: {}: fork: {e}", opts.proto);
            return 1;
        }
    }
    0
}

/// `listen1`: announce `address` and run `cmd` for every call, in the
/// foreground, until the announcement fails.
pub fn cmd_listen1(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if let Some((mode, rest)) = hidden(args) {
        return target::hidden("listen1", mode, rest, stderr);
    }
    let opts = match Listen1Opts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "{e}");
            return 2;
        }
    };
    target::listen1(&opts, stdout, stderr)
}

/// The donor's `syslog(…, "listen", …)`: r9 has no log daemon, so the
/// line goes to standard error.
fn log(stderr: &mut dyn Write, line: &str) {
    let _ = writeln!(stderr, "listen: {line}");
}

/// The per-call program's argument vector: `listen1`'s command as given,
/// or `aux/listen`'s `prog serv proto dir`.
pub fn call_args(ndir: &str, bin_retry: bool, prog: &str, rest: &[String]) -> Vec<String> {
    let mut v = vec![CALL.to_string(), ndir.to_string(), flag(bin_retry).into(), prog.to_string()];
    v.extend(rest.iter().cloned());
    v
}

/// What `exec` is tried with: the program, then `/bin/<prog>` for a
/// relative name when `bin_retry` (listen1.c:117-119).
pub fn exec_candidates(prog: &str, bin_retry: bool) -> Vec<String> {
    let mut v = vec![prog.to_string()];
    if bin_retry && !prog.starts_with('/') {
        v.push(format!("/bin/{prog}"));
    }
    v
}

#[cfg(target_os = "r9")]
mod target {
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::r9::process::CommandExt;
    use std::os::r9::{MountFlags, bind};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use init::newns::{LiveNamespace, NamespaceOps, NsFlags};

    use super::*;

    /// This image again, named so it dispatches to `tool`.
    fn self_command(tool: &str) -> io::Result<Command> {
        let exe = std::env::current_exe()?;
        let program =
            if exe.components().count() == 1 { Path::new("/bin").join(&exe) } else { exe };
        let mut command = Command::new(&program);
        let named = program.file_name().and_then(|n| n.to_str());
        if named.and_then(crate::canonical) != Some(tool) {
            command.arg(tool);
        }
        Ok(command)
    }

    /// A detached copy of this image in one of its hidden modes, under
    /// spawn's `RFNAMEG|RFENVG|RFNOTEG`.
    pub fn detach(tool: &str, mode: &[String]) -> io::Result<Child> {
        self_command(tool)?.args(mode).spawn()
    }

    /// `newns`'s commands fail one by one without ending it (libauth
    /// newns.c ORs their results): only the namespace file itself must
    /// be there.
    struct Lenient(LiveNamespace);

    impl NamespaceOps for Lenient {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.0.new_namespace()
        }
        fn clear_namespace(&mut self) -> Result<(), String> {
            self.0.clear_namespace()
        }
        fn bind(&mut self, s: &str, t: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.bind(s, t, f);
            Ok(())
        }
        fn mount(&mut self, s: &str, t: &str, a: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.mount(s, t, a, f);
            Ok(())
        }
        fn unmount(&mut self, s: Option<&str>, t: &str) -> Result<(), String> {
            let _ = self.0.unmount(s, t);
            Ok(())
        }
        fn chdir(&mut self, p: &str) -> Result<(), String> {
            let _ = self.0.chdir(p);
            Ok(())
        }
        fn import(&mut self, s: &str, tr: &str, t: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.import(s, tr, t, f);
            Ok(())
        }
        fn read_file(&mut self, p: &str) -> Result<Vec<u8>, String> {
            self.0.read_file(p)
        }
        fn env(&mut self, n: &str) -> Option<String> {
            self.0.env(n)
        }
        fn set_env(&mut self, n: &str, v: &str) -> Result<(), String> {
            self.0.set_env(n, v)
        }
    }

    /// `becomenone`: `none` written to `#c/user`, then `newns("none",
    /// namespace)`.
    fn becomenone(namespace: Option<&str>) -> Result<(), String> {
        std::fs::OpenOptions::new()
            .write(true)
            .open("#c/user")
            .and_then(|mut f| f.write_all(b"none"))
            .map_err(|e| format!("can't become none: {e}"))?;
        let file = namespace.unwrap_or("/lib/namespace");
        init::newns::load(&mut Lenient(LiveNamespace), "none", file)
            .map_err(|e| format!("can't build namespace: {e}"))
    }

    /// Spawn the per-call program on `data`.
    fn newcall(
        tool: &str,
        data: File,
        ndir: &str,
        net_env: bool,
        bin_retry: bool,
        prog: &str,
        rest: &[String],
    ) -> io::Result<Child> {
        let out = data.try_clone()?;
        let err = data.try_clone()?;
        let mut command = self_command(tool)?;
        command
            .args(call_args(ndir, bin_retry, prog, rest))
            .stdin(Stdio::from(data))
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        if net_env {
            command.env("net", ndir);
        }
        command.spawn()
    }

    pub fn listen1(opts: &Listen1Opts, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
        let mut sink = io::sink();
        let out: &mut dyn Write = if opts.verbose { stdout } else { &mut sink };
        if !opts.trusted
            && let Err(e) = becomenone(None)
        {
            let _ = writeln!(stderr, "listen1: {e}");
            return 1;
        }
        let _ = writeln!(out, "listen started");
        let ann = match announce(&opts.address) {
            Ok(a) => a,
            Err(e) => {
                let _ = writeln!(stderr, "listen1: announce {}: {e}", opts.address);
                return 1;
            }
        };
        loop {
            let (mut nctl, ndir) = match listen(&ann.dir) {
                Ok(l) => l,
                Err(e) => {
                    let _ = writeln!(stderr, "listen1: listen {}: {e}", opts.address);
                    return 1;
                }
            };
            let data = match accept(&mut nctl, &ndir) {
                Ok(d) => d,
                Err(e) => {
                    let _ =
                        writeln!(stderr, "accept {}: can't open  {ndir}/data: {e}", opts.address);
                    continue;
                }
            };
            let _ = writeln!(
                out,
                "incoming call for {} from {} in {ndir}",
                opts.address,
                remote_host(&ndir)
            );
            let _ = verb(&mut nctl, "keepalive");
            let (prog, rest) = opts.command.split_first().expect("parse keeps a command");
            if newcall("listen1", data, &ndir, true, true, prog, rest).is_err() {
                reject(&mut nctl, &ndir, "host overloaded");
            }
        }
    }

    pub fn hidden(tool: &str, mode: &str, rest: &[String], stderr: &mut dyn Write) -> i32 {
        match (mode, rest) {
            (CALL, [ndir, retry, prog, args @ ..]) => call(ndir, retry == "1", prog, args, stderr),
            (DIR, [protodir, srvdir, trusted, quiet, immutable, ns @ ..]) => listendir(
                protodir,
                srvdir,
                trusted == "1",
                quiet == "1",
                immutable == "1",
                ns.first().map(String::as_str),
                stderr,
            ),
            (SERVE, [protodir, srvdir, dialstr, quiet]) => {
                serve(protodir, srvdir, dialstr, quiet == "1", stderr)
            }
            _ => {
                let _ = writeln!(stderr, "{tool}: bad {mode} arguments");
                2
            }
        }
    }

    /// The per-call child: the data file over `/dev/cons`, then the exec.
    fn call(
        ndir: &str,
        bin_retry: bool,
        prog: &str,
        args: &[String],
        stderr: &mut dyn Write,
    ) -> i32 {
        let _ = bind(Path::new(&format!("{ndir}/data")), Path::new("/dev/cons"), MountFlags::MREPL);
        let mut last = None;
        for candidate in exec_candidates(prog, bin_retry) {
            last = Some(Command::new(&candidate).args(args).exec());
        }
        let why = last.map(|e| e.to_string()).unwrap_or_default();
        let _ = writeln!(stderr, "listen: exec {prog}: {why}");
        1
    }

    /// `listendir`: the detached loop over one service directory.
    fn listendir(
        protodir: &str,
        srvdir: &str,
        trusted: bool,
        quiet: bool,
        immutable: bool,
        namespace: Option<&str>,
        stderr: &mut dyn Write,
    ) -> i32 {
        let proto = protodir.rsplit('/').next().unwrap_or(protodir).to_string();
        if !trusted && let Err(e) = becomenone(namespace) {
            log(stderr, &format!("{proto}: {e}"));
            return 1;
        }
        let mut announcements: Vec<(String, Option<Child>)> = Vec::new();
        let scan = |announcements: &mut Vec<(String, Option<Child>)>| {
            for verdict in scan_entries(&proto, protodir, &service_entries(srvdir)) {
                match verdict {
                    Scan::Add(a) => {
                        if !announcements.iter().any(|(x, _)| *x == a) {
                            announcements.push((a, None));
                        }
                    }
                    Scan::Del(a) => {
                        if let Some(i) = announcements.iter().position(|(x, _)| *x == a) {
                            let (_, child) = announcements.remove(i);
                            if let Some(mut child) = child {
                                let _ = child.kill();
                            }
                        }
                    }
                }
            }
        };
        scan(&mut announcements);
        let pid = std::process::id();
        loop {
            for (a, child) in announcements.iter_mut().filter(|(_, c)| c.is_none()) {
                std::thread::sleep(Duration::from_millis(u64::from((pid * 10) % 200)));
                let mode = [
                    SERVE.to_string(),
                    protodir.into(),
                    srvdir.into(),
                    a.clone(),
                    flag(quiet).into(),
                ];
                match detach("listen", &mode) {
                    Ok(c) => *child = Some(c),
                    Err(e) => log(stderr, &format!("couldn't fork for {a}: {e}")),
                }
            }
            // The donor waits under a 60-second alarm (or, fixed, for one
            // death); here the children are polled.
            let start = Instant::now();
            loop {
                let mut died = false;
                for (_, child) in announcements.iter_mut() {
                    if let Some(c) = child
                        && matches!(c.try_wait(), Ok(Some(_)) | Err(_))
                    {
                        *child = None;
                        died = true;
                    }
                }
                if (immutable && died) || (!immutable && start.elapsed() >= Duration::from_secs(60))
                {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            if !immutable {
                scan(&mut announcements);
            }
            if let Some(left) = Duration::from_secs(60).checked_sub(start.elapsed()) {
                std::thread::sleep(left);
            }
        }
    }

    /// One announcement's loop: announce, take calls, announce again when
    /// the listen fails.  An address in use ends it (`addr-in-use`), as
    /// any other announce failure does (`ctl`).
    fn serve(
        protodir: &str,
        srvdir: &str,
        dialstr: &str,
        quiet: bool,
        stderr: &mut dyn Write,
    ) -> i32 {
        let proto = protodir.rsplit('/').next().unwrap_or(protodir).to_string();
        loop {
            let ann = match announce(dialstr) {
                Ok(a) => a,
                Err(e) => {
                    log(stderr, &format!("giving up on {dialstr}: {e}"));
                    let why: &[u8] = if e.to_string().contains("address in use") {
                        b"addr-in-use"
                    } else {
                        b"ctl"
                    };
                    std::os::r9::exit(why);
                }
            };
            dolisten(&proto, &ann, srvdir, quiet, stderr);
        }
    }

    fn dolisten(proto: &str, ann: &Announced, srvdir: &str, quiet: bool, stderr: &mut dyn Write) {
        loop {
            let (mut nctl, ndir) = match listen(&ann.dir) {
                Ok(l) => l,
                Err(e) => {
                    if !quiet {
                        log(stderr, &format!("listen: {e}"));
                    }
                    return;
                }
            };
            let (prog, serv) = findserv(proto, &ndir, srvdir);
            let Some(prog) = prog else {
                if !quiet {
                    log(
                        stderr,
                        &format!("{proto}: unknown service '{serv}' from '{}'", remote_host(&ndir)),
                    );
                }
                reject(&mut nctl, &ndir, "connection refused");
                continue;
            };
            let data = match accept(&mut nctl, &ndir) {
                Ok(d) => d,
                Err(e) => {
                    log(stderr, &format!("can't open {ndir}/data: {e}"));
                    continue;
                }
            };
            let _ = verb(&mut nctl, "keepalive");
            if !quiet {
                log(
                    stderr,
                    &format!("{proto} call for {serv} on chan {ndir} ({})", remote_host(&ndir)),
                );
            }
            let rest = [serv.clone(), proto.to_string(), ndir.clone()];
            if newcall("listen", data, &ndir, false, false, &prog, &rest).is_err() {
                reject(&mut nctl, &ndir, "host overloaded");
            }
        }
    }
}

#[cfg(not(target_os = "r9"))]
mod target {
    use std::io::Write;

    use super::Listen1Opts;

    const NO_NET: &str = "needs r9's /net and its fork";

    pub fn detach(_tool: &str, _mode: &[String]) -> std::io::Result<()> {
        Err(std::io::Error::other(NO_NET))
    }

    pub fn listen1(_opts: &Listen1Opts, _stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
        let _ = writeln!(stderr, "listen1: {NO_NET}");
        1
    }

    pub fn hidden(tool: &str, _mode: &str, _rest: &[String], stderr: &mut dyn Write) -> i32 {
        let _ = writeln!(stderr, "{tool}: {NO_NET}");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn dial_strings_split_at_the_network_directory() {
        assert_eq!(split_netdir("tcp!*!567").unwrap(), ("/net".into(), "tcp!*!567".into()));
        assert_eq!(
            split_netdir("/net.alt/tcp!*!7").unwrap(),
            ("/net.alt".into(), "tcp!*!7".into())
        );
        assert!(split_netdir("tcp").is_err());
        assert!(split_netdir("/tcp!*!7").is_err());
    }

    #[test]
    fn identity_translation_names_the_clone() {
        assert_eq!(ident_trans("/net", "tcp!*!7777"), ("/net/tcp/clone".into(), "*!7777".into()));
    }

    #[test]
    fn cs_answers_are_rerooted_at_the_netdir() {
        assert_eq!(
            cs_trans("/net.alt", "/net/tcp/clone *!564\n"),
            Some(("/net.alt/tcp/clone".into(), "*!564".into()))
        );
        assert_eq!(cs_trans("/net", "tcp!*!564"), None);
    }

    #[test]
    fn siblings_share_the_protocol_directory() {
        assert_eq!(sibling("/net/tcp/clone", "3\n"), "/net/tcp/3");
        assert_eq!(sibling("/net/tcp/3", "4"), "/net/tcp/4");
    }

    #[test]
    fn the_service_is_proto_and_local_port() {
        assert_eq!(service_name("tcp", "127.0.0.1!9901\n").as_deref(), Some("tcp9901"));
        assert_eq!(service_name("tcp", "127.0.0.1").as_deref(), Some("tcplogin"));
        assert_eq!(service_name("tcp", "1.2.3.4!../../bin/rc"), None);
        assert_eq!(service_name("tcp", "1.2.3.4!.hidden"), None);
        assert_eq!(service_name("tcp", &format!("h!{}", "9".repeat(61))), None);
    }

    #[test]
    fn scandir_announces_nonempty_proto_files() {
        let e = |name: &str, dir: bool, len: u64| Entry { name: name.into(), dir, len };
        let got = scan_entries(
            "tcp",
            "tcp",
            &[
                e("tcp9901", false, 10),
                e("tcp17010", false, 0),
                e("il566", false, 3),
                e("tcpdir", true, 0),
            ],
        );
        assert_eq!(got, vec![Scan::Add("tcp!*!9901".into()), Scan::Del("tcp!*!17010".into())]);
        assert_eq!(
            scan_entries("tcp", "/net.alt/tcp", &[e("tcp7", false, 1)]),
            vec![Scan::Add("/net.alt/tcp!*!7".into())]
        );
    }

    #[test]
    fn listen_defaults_to_bin_service_and_tcp() {
        let o = ListenOpts::parse(&[]).unwrap();
        assert_eq!(o.servdir.as_deref(), Some("/bin/service"));
        assert_eq!(o.trustdir, None);
        assert_eq!((o.protodir.as_str(), o.proto.as_str()), ("tcp", "tcp"));
    }

    #[test]
    fn listen_t_alone_has_no_untrusted_dir() {
        let o = ListenOpts::parse(&s(&["-q", "-t", "/boot", "tcp"])).unwrap();
        assert_eq!(o.servdir, None);
        assert_eq!(o.trustdir.as_deref(), Some("/boot"));
        assert!(o.quiet && !o.immutable);
        let o = ListenOpts::parse(&s(&["-i", "-d", "/s", "-t", "/t", "/net.alt/il"])).unwrap();
        assert_eq!((o.servdir.as_deref(), o.trustdir.as_deref()), (Some("/s"), Some("/t")));
        assert_eq!((o.protodir.as_str(), o.proto.as_str()), ("/net.alt/il", "il"));
        assert!(o.immutable);
        assert!(ListenOpts::parse(&s(&["tcp", "il"])).is_err());
    }

    #[test]
    fn listen1_takes_the_address_then_the_command() {
        let o = Listen1Opts::parse(&s(&["-t", "tcp!*!567", "/amd64/bin/authsrv", "-d"])).unwrap();
        assert!(o.trusted && !o.verbose);
        assert_eq!(o.address, "tcp!*!567");
        assert_eq!(o.command, s(&["/amd64/bin/authsrv", "-d"]));
        assert!(Listen1Opts::parse(&s(&["tcp!*!7777"])).is_err());
        assert!(Listen1Opts::parse(&s(&["-x", "tcp!*!7", "echo"])).is_err());
        let o = Listen1Opts::parse(&s(&["-tv", "tcp!*!7", "echo", "hi"])).unwrap();
        assert!(o.trusted && o.verbose);
    }

    #[test]
    fn the_call_mode_carries_the_command() {
        assert_eq!(
            call_args("/net/tcp/4", true, "echo", &s(&["hi"])),
            s(&[CALL, "/net/tcp/4", "1", "echo", "hi"])
        );
        assert_eq!(hidden(&s(&[CALL, "x"])).map(|(m, r)| (m, r.len())), Some((CALL, 1)));
        assert_eq!(hidden(&s(&["-t", "x"])), None);
        assert_eq!(exec_candidates("echo", true), s(&["echo", "/bin/echo"]));
        assert_eq!(exec_candidates("echo", false), s(&["echo"]));
        assert_eq!(exec_candidates("/bin/echo", true), s(&["/bin/echo"]));
    }

    /// The file protocol of announce/listen/accept against a tree of plain
    /// files standing in for `/net`.
    #[test]
    fn announce_listen_accept_walk_the_conversation_files() {
        let root = std::env::temp_dir().join(format!("listen-net-{}", std::process::id()));
        let tcp = root.join("tcp");
        std::fs::create_dir_all(tcp.join("3")).unwrap();
        std::fs::create_dir_all(tcp.join("4")).unwrap();
        std::fs::write(tcp.join("clone"), "3").unwrap();
        std::fs::write(tcp.join("3/listen"), "4").unwrap();
        std::fs::write(tcp.join("4/data"), "").unwrap();
        std::fs::write(tcp.join("4/local"), "127.0.0.1!9901\n").unwrap();
        std::fs::write(tcp.join("4/remote"), "10.0.0.7!40000\n").unwrap();
        let netdir = root.to_string_lossy().into_owned();

        let ann = announce(&format!("{netdir}/tcp!*!9901")).unwrap();
        assert_eq!(ann.dir, format!("{netdir}/tcp/3"));
        assert_eq!(std::fs::read_to_string(tcp.join("clone")).unwrap(), "3announce *!9901");

        let (mut nctl, ndir) = listen(&ann.dir).unwrap();
        assert_eq!(ndir, format!("{netdir}/tcp/4"));
        let _data = accept(&mut nctl, &ndir).unwrap();
        assert_eq!(std::fs::read_to_string(tcp.join("3/listen")).unwrap(), "4accept 4");
        assert_eq!(remote_host(&ndir), "10.0.0.7");

        let srv = root.join("service");
        std::fs::create_dir_all(&srv).unwrap();
        let srvdir = srv.to_string_lossy().into_owned();
        assert_eq!(findserv("tcp", &ndir, &srvdir), (None, "tcp9901".into()));
        std::fs::write(srv.join("tcp9901"), "").unwrap();
        assert_eq!(findserv("tcp", &ndir, &srvdir), (None, "tcp9901".into()));
        std::fs::write(srv.join("tcp9901"), "#!/bin/rc\n").unwrap();
        assert_eq!(
            findserv("tcp", &ndir, &srvdir),
            (Some(format!("{srvdir}/tcp9901")), "tcp9901".into())
        );
        std::fs::write(srv.join("tcp17010"), "").unwrap();
        let mut scanned = scan_entries("tcp", "tcp", &service_entries(&srvdir));
        scanned.sort_by_key(|s| format!("{s:?}"));
        assert_eq!(scanned, vec![Scan::Add("tcp!*!9901".into()), Scan::Del("tcp!*!17010".into())]);
        assert!(service_entries(&format!("{srvdir}/absent")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
