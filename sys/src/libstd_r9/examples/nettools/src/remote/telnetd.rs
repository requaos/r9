//! `telnetd` and `rlogind` (Harvey ip/telnetd.c, ip/rlogind.c): run by
//! listen with the call on fd 0, authenticate the user with factotum's
//! p9cr challenge (`none` only with `-a`), become them, then run
//! `rc -il` over the connection.  There is no trusted (`-t`) mode and no
//! unauthenticated session.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use r9_cmdlib::auth::{AuthRpc, FactotumRpc, Identity, auth_challenge, auth_chuid};
use r9_cmdlib::quote;

use crate::cli::Args;
use crate::remote::authlive::{LiveIdentity, call_fd};
use crate::remote::rlogin::Start;
use crate::remote::telnet::{Codec, DO, Event, OPT_ECHO, WILL, command};

const OPT_TERM: u8 = 24;
const OPT_XLOC: u8 = 23;
const MAX_TRIES: usize = 5;
const MAX_USER: usize = 64;

/// telnetd's flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    /// `-n`/`-p`: no option negotiation.
    pub noproto: bool,
    /// `-a` clears it: `none` may log in.
    pub nonone: bool,
    /// `-N`: only noworld logins, which r9 cannot do.
    pub noworldonly: bool,
    /// `-u user`.
    pub user: String,
}

impl Default for Opts {
    fn default() -> Self {
        Self { noproto: false, nonone: true, noworldonly: false, user: String::new() }
    }
}

/// Parse telnetd's command line.
pub fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let a = Args::parse(args, "u")?;
    if a.has('t') {
        return Err("-t (trusted, unauthenticated) is not supported".into());
    }
    Ok(Opts {
        noproto: a.has('n') || a.has('p'),
        nonone: !a.has('a'),
        noworldonly: a.has('N'),
        user: a.value('u').unwrap_or("").chars().take(MAX_USER).collect(),
    })
}

/// The network side with telnet commands taken out.
pub struct NetIn<R> {
    rd: R,
    codec: Codec,
    pending: VecDeque<u8>,
}

impl<R: Read> NetIn<R> {
    pub fn new(rd: R) -> Self {
        Self { rd, codec: Codec::new(), pending: VecDeque::new() }
    }

    fn byte(&mut self) -> Option<u8> {
        while self.pending.is_empty() {
            let mut buf = [0u8; 512];
            let n = self.rd.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            for event in self.codec.feed(&buf[..n]) {
                if let Event::Data(d) = event {
                    self.pending.extend(d);
                }
            }
        }
        self.pending.pop_front()
    }

    /// telnetd.c `prompt`: print `p: ` and read to the end of the line.
    pub fn prompt<W: Write + ?Sized>(&mut self, wr: &mut W, p: &str) -> Result<String, String> {
        write!(wr, "{p}: ").and_then(|_| wr.flush()).map_err(|e| e.to_string())?;
        let mut line = Vec::new();
        loop {
            let b = self.byte().ok_or("fromnet: hungup")?;
            match b {
                b'\n' | b'\0' if line.is_empty() => continue,
                b'\r' | b'\n' => break,
                _ if line.len() < 256 => line.push(b),
                _ => {}
            }
        }
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    /// Whatever arrives after login, for the shell.
    pub fn into_parts(self) -> (R, VecDeque<u8>, Codec) {
        (self.rd, self.pending, self.codec)
    }
}

/// telnetd.c `challuser`.
fn challuser<R, W, A, F, I>(net: &mut NetIn<R>, wr: &mut W, opts: &Opts, user: &str, rpc: &mut F, id: &mut I) -> Result<(), String>
where
    R: Read,
    W: Write + ?Sized,
    A: AuthRpc,
    F: FnMut() -> Result<A, String>,
    I: Identity + ?Sized,
{
    if user == "none" {
        if opts.nonone {
            return Err("none disallowed".into());
        }
        id.become_none()?;
        return id.newns("none", None);
    }
    let ch = auth_challenge(rpc()?, &format!("proto=p9cr role=server user={}", quote(user)))?;
    let response = net.prompt(wr, &format!("challenge: {}\r\nresponse", ch.chal_text()))?;
    let ai = match ch.respond(None, response.as_bytes()) {
        Ok(ai) => ai,
        Err(e) => {
            let _ = writeln!(wr, "!{e}");
            return Err(e);
        }
    };
    auth_chuid(&ai, None, id)
}

/// telnetd.c's login loop: up to five tries, then refuse.  `user` is the
/// `-u` name or empty for a prompt; the logged-in user comes back.
pub fn login<R, W, A, F, I>(net: &mut NetIn<R>, wr: &mut W, opts: &Opts, mut rpc: F, id: &mut I) -> Result<String, String>
where
    R: Read,
    W: Write + ?Sized,
    A: AuthRpc,
    F: FnMut() -> Result<A, String>,
    I: Identity + ?Sized,
{
    let mut user = opts.user.clone();
    let mut tries = 0;
    loop {
        if user.is_empty() {
            user = net.prompt(wr, "user")?.chars().take(MAX_USER).collect();
        }
        let attempt = if opts.noworldonly {
            Err("noworld logins need authsrv, which r9 does not have".to_string())
        } else {
            challuser(net, wr, opts, &user, &mut rpc, id)
        };
        match attempt {
            Ok(()) => return Ok(user),
            Err(e) => {
                tries += 1;
                if tries == MAX_TRIES {
                    let _ = write!(wr, "authentication failure:{e}\r\n");
                    let _ = wr.flush();
                    return Err(format!("failed as {user}: {e}"));
                }
            }
        }
    }
}

fn net_to_shell(data: &[u8], last_cr: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        match b {
            b'\n' | b'\0' if *last_cr => {}
            b'\r' => out.push(b'\n'),
            _ => out.push(b),
        }
        *last_cr = b == b'\r';
    }
    out
}

fn shell_to_net(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in &Codec::encode(data) {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

/// `rc -il` over the authenticated connection.
fn session<R: Read + Send + 'static, W: Write + Send + 'static>(net: NetIn<R>, mut wr: W) -> i32 {
    let mut child = match Command::new("/bin/rc")
        .arg("-il")
        .env("service", "con")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = write!(wr, "telnetd: /bin/rc: {e}\r\n");
            return 1;
        }
    };
    let (Some(mut input), Some(mut output), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return 1;
    };
    let shared = std::sync::Arc::new(std::sync::Mutex::new(wr));
    let err_out = shared.clone();
    let pump_err = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = errors.read(&mut buf) {
            if n == 0 {
                break;
            }
            let Ok(mut w) = err_out.lock() else { break };
            if w.write_all(&shell_to_net(&buf[..n])).and_then(|_| w.flush()).is_err() {
                break;
            }
        }
    });
    let (mut rd, pending, mut codec) = net.into_parts();
    std::thread::spawn(move || {
        let mut last_cr = false;
        let first: Vec<u8> = pending.into_iter().collect();
        if input.write_all(&net_to_shell(&first, &mut last_cr)).is_err() {
            return;
        }
        let mut buf = [0u8; 4096];
        while let Ok(n) = rd.read(&mut buf) {
            if n == 0 {
                break;
            }
            for event in codec.feed(&buf[..n]) {
                if let Event::Data(d) = event
                    && input.write_all(&net_to_shell(&d, &mut last_cr)).is_err()
                {
                    return;
                }
            }
        }
    });
    let mut buf = [0u8; 4096];
    while let Ok(n) = output.read(&mut buf) {
        if n == 0 {
            break;
        }
        let Ok(mut w) = shared.lock() else { break };
        if w.write_all(&shell_to_net(&buf[..n])).and_then(|_| w.flush()).is_err() {
            break;
        }
    }
    let _ = pump_err.join();
    child.wait().ok().and_then(|s| s.code()).unwrap_or(1)
}

fn serve(opts: &Opts, rd: std::fs::File, mut wr: std::fs::File, stderr: &mut dyn Write) -> i32 {
    if !opts.noproto {
        let mut hello = Vec::new();
        hello.extend_from_slice(&command(WILL, OPT_ECHO));
        hello.extend_from_slice(&command(DO, OPT_TERM));
        hello.extend_from_slice(&command(DO, OPT_XLOC));
        let _ = wr.write_all(&hello);
    }
    let mut net = NetIn::new(rd);
    match login(&mut net, &mut wr, opts, FactotumRpc::open, &mut LiveIdentity) {
        Ok(_) => session(net, wr),
        Err(e) => {
            let _ = writeln!(stderr, "telnetd: {e}");
            1
        }
    }
}

fn call_pair() -> Result<(std::fs::File, std::fs::File), String> {
    let rd = call_fd()?;
    let wr = rd.try_clone().map_err(|e| e.to_string())?;
    Ok((rd, wr))
}

/// `telnetd [-adnpN] [-u user] [netdir]`.
pub fn cmd_telnetd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let opts = match parse_opts(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "telnetd: {e}");
            return 2;
        }
    };
    match call_pair() {
        Ok((rd, wr)) => serve(&opts, rd, wr, stderr),
        Err(e) => {
            let _ = writeln!(stderr, "telnetd: {e}");
            1
        }
    }
}

/// rlogind.c: the start message's NUL-ended strings, then `telnetd -n -u luser`.
pub fn read_start<R: Read + ?Sized>(rd: &mut R) -> Result<Start, String> {
    let mut fields = Vec::new();
    for _ in 0..4 {
        let mut s = Vec::new();
        let mut b = [0u8; 1];
        loop {
            match rd.read(&mut b) {
                Ok(1) if b[0] == 0 => break,
                Ok(1) if s.len() < 127 => s.push(b[0]),
                Ok(1) => {}
                _ => return Err("rlogind: short start message".into()),
            }
        }
        fields.push(String::from_utf8_lossy(&s).into_owned());
    }
    Ok(Start { local_user: fields[1].clone(), remote_user: fields[2].clone(), terminal: fields[3].clone() })
}

/// The `telnetd -n -u luser` rlogind hands the call to.
pub fn rlogind_opts(start: &Start) -> Opts {
    let luser = if start.remote_user.is_empty() { &start.local_user } else { &start.remote_user };
    Opts { noproto: true, user: luser.chars().take(MAX_USER).collect(), ..Opts::default() }
}

/// `rlogind`.
pub fn cmd_rlogind(_args: &[String], stderr: &mut dyn Write) -> i32 {
    let (mut rd, mut wr) = match call_pair() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(stderr, "rlogind: {e}");
            return 1;
        }
    };
    let start = match read_start(&mut rd) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "{e}");
            return 1;
        }
    };
    let _ = wr.write_all(&[0]);
    serve(&rlogind_opts(&start), rd, wr, stderr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_cmdlib::auth::encode_authinfo;
    use r9_cmdlib::auth::mock::{NoFactotum, RecordingIdentity, ScriptRpc};
    use r9_cmdlib::auth::AuthInfo;

    fn run<A: AuthRpc>(opts: &Opts, input: &[u8], rpc: impl FnMut() -> Result<A, String>, id: &mut RecordingIdentity) -> (Result<String, String>, String) {
        let mut net = NetIn::new(input);
        let mut out = Vec::new();
        let r = login(&mut net, &mut out, opts, rpc, id);
        (r, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn flags_follow_harvey_and_trusted_mode_is_refused() {
        let o = parse_opts(&["-n".into(), "-u".into(), "glenda".into()]).unwrap();
        assert!(o.noproto && o.nonone && o.user == "glenda");
        assert!(!parse_opts(&["-a".into()]).unwrap().nonone);
        assert!(parse_opts(&["-t".into()]).is_err());
    }

    #[test]
    fn telnetd_refuses_without_factotum_after_five_tries() {
        let mut id = RecordingIdentity::default();
        let (r, out) = run(&Opts::default(), b"glenda\r\n", || Ok(NoFactotum), &mut id);
        assert!(r.is_err());
        assert!(out.starts_with("user: "), "{out}");
        assert!(out.contains("authentication failure:"), "{out}");
        assert!(id.caps.is_empty() && id.namespaces.is_empty() && id.nones == 0);
        let missing = || -> Result<NoFactotum, String> { Err("opening /mnt/factotum/rpc: absent".into()) };
        assert!(run(&Opts::default(), b"glenda\r\n", missing, &mut id).0.is_err());
    }

    #[test]
    fn telnetd_refuses_none_unless_dash_a() {
        let mut id = RecordingIdentity::default();
        let (r, out) = run(&Opts::default(), b"none\r\n", || Ok(NoFactotum), &mut id);
        assert!(r.is_err() && out.contains("authentication failure:none disallowed"), "{out}");
        assert_eq!(id.nones, 0);
        let opts = Opts { nonone: false, ..Opts::default() };
        assert_eq!(run(&opts, b"none\r\n", || Ok(NoFactotum), &mut id).0.unwrap(), "none");
        assert_eq!(id.nones, 1);
        assert_eq!(id.namespaces, [("none".to_string(), None)]);
        let mut stuck = RecordingIdentity { fail_none: true, ..RecordingIdentity::default() };
        assert!(run(&opts, b"none\r\n", || Ok(NoFactotum), &mut stuck).0.is_err());
    }

    #[test]
    fn telnetd_wrong_response_is_refused_and_a_right_one_logs_in() {
        let ai = AuthInfo { cuid: "norbert".into(), suid: "glenda".into(), cap: "glenda@norbert@k".into(), secret: vec![] };
        let mut ok_ai = b"ok ".to_vec();
        ok_ai.extend_from_slice(&encode_authinfo(&ai));
        let script = move |resp: &[u8], verdict: &[u8]| {
            ScriptRpc::new()
                .expect("start", b"proto=p9cr role=server user=norbert", b"ok")
                .expect("read", b"", b"ok 4711")
                .expect("write", resp, verdict)
                .expect("read", b"", b"done")
                .expect("authinfo", b"", &ok_ai)
        };
        let mut id = RecordingIdentity::default();
        let s = script.clone();
        let (r, out) = run(&Opts::default(), b"norbert\r\nbadbad\r\n", move || Ok(s(b"badbad", b"error response mismatch")), &mut id);
        assert!(r.is_err());
        assert!(out.contains("challenge: 4711\r\nresponse: "), "{out}");
        assert!(id.caps.is_empty());
        let (r, _) = run(&Opts::default(), b"norbert\r\n0123abcd\r\n", move || Ok(script(b"0123abcd", b"ok")), &mut id);
        assert_eq!(r.unwrap(), "norbert");
        assert_eq!(id.caps, ["glenda@norbert@k"]);
    }

    #[test]
    fn rlogind_hands_luser_to_telnetd_and_still_authenticates() {
        let start = read_start(&mut &b"\0glenda\0norbert\0vt100/9600\0"[..]).unwrap();
        let opts = rlogind_opts(&start);
        assert_eq!(opts.user, "norbert");
        assert!(opts.noproto && opts.nonone);
        let mut id = RecordingIdentity::default();
        assert!(run(&opts, b"", || Ok(NoFactotum), &mut id).0.is_err());
        assert!(id.caps.is_empty());
        assert_eq!(rlogind_opts(&read_start(&mut &b"\0glenda\0\0t\0"[..]).unwrap()).user, "glenda");
    }

    #[test]
    fn line_conversions() {
        let mut cr = false;
        assert_eq!(net_to_shell(b"ls\r\n", &mut cr), b"ls\n");
        assert_eq!(net_to_shell(b"a\r\0b", &mut cr), b"a\nb");
        assert_eq!(shell_to_net(b"x\n"), b"x\r\n");
    }
}
