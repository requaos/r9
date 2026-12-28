//! `factotum` — Plan 9 authentication agent for r9:
//! the thin r9 shell over `factotum`'s `#![forbid(unsafe_code)]` core.
//!
//! Parses Plan 9 flags (`-DSdknpu -a authaddr -m mtpt -s service`) plus r9's
//! `-L` (run the legacy p9sk1/p9any ticket line; off by default, since the
//! mesh domain authority is r9's only identity root) and `-v vault` (unlock
//! a passphrase vault of mesh keys at start; `-g params` prompts for a key on
//! `/dev/cons` and sends it to `<mtpt>/factotum/ctl`), opens
//! `#¤/caphash`, loads `-S` NVRAM only under `-L` and posts `/srv/<service>`
//! (`0666 | OCEXEC | ORCLOSE`), forks the daemon child (`std::os::r9::fork`,
//! the single `unsafe` block in this crate), isolates the child with
//! `RFNAMEG | RFNOTEG | RFNOLEGACY` and `#p/<pid>/ctl`
//! `"private"`/`"noswap"`, serves 9P
//! via `r9_9p::serve`, and mounts `/mnt` (`MBEFORE`) in the parent before
//! exiting 0.

#![allow(unexpected_cfgs)]

#[allow(dead_code)]
fn validate_cli(rest: &[String]) -> Result<(), String> {
    if matches!(rest.first().map(String::as_str), Some("receive-v3" | "restore-v3" | "login-v3")) {
        return Err("versioned subcommands are removed; use receive, restore, or login".into());
    }
    if rest.iter().any(|a| a == "-2" || a.starts_with("-2") && a.len() > 2) {
        return Err("factotum -2 is removed; use -P <profile> or --profile <profile>".into());
    }
    if rest.iter().any(|a| a == "--profile-v2" || a.starts_with("--profile-v2=")) {
        return Err("profile-v2 is removed; use -P or --profile".into());
    }
    Ok(())
}

#[allow(dead_code)]
fn normalize_cli_args(rest: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if let Some(value) = arg.strip_prefix("--profile=") {
            out.push("-P".to_string());
            out.push(value.to_string());
        } else if arg == "--profile" && i + 1 < rest.len() {
            out.push("-P".to_string());
            out.push(rest[i + 1].clone());
            i += 1;
        } else {
            out.push(arg.clone());
        }
        i += 1;
    }
    out
}

#[cfg(target_os = "r9")]
mod r9_shell {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::net::{IpAddr, SocketAddr, TcpStream};
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::os::r9::fs::OpenOptionsExt;
    use std::os::r9::{MountFlags, Rfork, bind, fork, mount, rfork_self};
    use std::path::Path;
    use std::process::ExitCode;
    use std::time::{SystemTime, UNIX_EPOCH};

    use factotum::cap::SHA1_LEN;
    use factotum::env::Env;
    use factotum::fs::{FactotumConfig, FactotumFs};
    use factotum::getkey::{Cons, prompt_for_key, readcons, unlock_prompt};
    use factotum::login::{
        FileFactotum, LOGIN_KEYS, STALE_CRL_WARNING, console_login, load_public_keys, session_env,
    };
    use factotum::ndb;
    use factotum::proto::noise_ik::{Provider, Resident};
    use factotum::rpc::SegmentRole;
    use factotum::wire::{AERRLEN, AUTH_ERR, AUTH_OK, NVRSAFE_LEN, Nvrsafe, TICKETLEN, TICKREQLEN};
    use r9_cmdlib::{ArgParser, quote};
    use std::process::Command;
    use std::sync::{Arc, Mutex, Weak};

    const AUTH_OKVAR: u8 = 9;
    const PB_MSG: &str = "AS protocol botch";

    struct R9Env {
        profile: Option<Arc<Mutex<Resident>>>,
        caphash: Option<File>,
        urandom: Option<File>,
        authaddr: Option<String>,
    }

    impl R9Env {
        fn new(caphash: Option<File>, authaddr: Option<String>) -> Self {
            let urandom = File::open("#c/urandom").ok();
            Self { caphash, urandom, authaddr, profile: None }
        }

        fn ensure_net_cs() -> bool {
            if Path::new("/net/tcp").metadata().is_err() {
                let _ = bind(Path::new("#I"), Path::new("/net"), MountFlags::MBEFORE);
            }
            if Path::new("/net/cs").metadata().is_ok() {
                return true;
            }
            if let Ok(srv) = OpenOptions::new().read(true).write(true).open("#s/cs")
                && mount(srv.as_fd(), None, Path::new("/net"), MountFlags::MBEFORE, "").is_ok()
            {
                return true;
            }
            false
        }

        fn cs_query(query: &str) -> Option<String> {
            let mut f = OpenOptions::new().read(true).write(true).open("/net/cs").ok()?;
            let _ = f.seek(SeekFrom::Start(0));
            f.write_all(query.as_bytes()).ok()?;
            let _ = f.seek(SeekFrom::Start(0));
            let mut out = String::new();
            let mut buf = [0u8; 1024];
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        out.push_str(&String::from_utf8_lossy(&buf[..n]));
                        out.push('\n');
                    }
                    Err(_) => break,
                }
            }
            if out.is_empty() { None } else { Some(out) }
        }

        fn resolve_via_cs(authdom: &str) -> Option<SocketAddr> {
            if !Self::ensure_net_cs() {
                return None;
            }
            let host = Self::cs_query(&format!("!authdom={authdom} auth=*"))
                .and_then(|r| ndb::parse_cs_attr(&r, "auth"))
                .or_else(|| {
                    Self::cs_query(&format!("!dom={authdom} auth=*"))
                        .and_then(|r| ndb::parse_cs_attr(&r, "auth"))
                })
                .unwrap_or_else(|| format!("p9auth.{authdom}"));
            if let Some((h, port)) = ndb::parse_dial_addr(&host, ndb::TICKET_PORT)
                && let Ok(ip) = h.parse::<IpAddr>()
            {
                return Some(SocketAddr::new(ip, port));
            }
            let reply = Self::cs_query(&format!("tcp!{host}!ticket"))?;
            ndb::parse_cs_reply(&reply)
        }

        fn resolve_auth_addr(&self, authdom: &str) -> Option<SocketAddr> {
            if let Some(sa) = Self::resolve_via_cs(authdom) {
                return Some(sa);
            }
            if let Some(ref raw) = self.authaddr
                && let Some((host, port)) = ndb::parse_dial_addr(raw, ndb::TICKET_PORT)
            {
                if let Ok(ip) = host.parse::<IpAddr>() {
                    return Some(SocketAddr::new(ip, port));
                }
                if let Ok(text) = std::fs::read_to_string("/lib/ndb/local")
                    && let Some(sa) = ndb::lookup_ndb_auth(&text, &host)
                {
                    return Some(SocketAddr::new(sa.ip(), port));
                }
            }
            if let Ok(text) = std::fs::read_to_string("/lib/ndb/local")
                && let Some(sa) = ndb::lookup_ndb_auth(&text, authdom)
            {
                return Some(sa);
            }
            None
        }
    }

    impl Provider for R9Env {
        type Profile = Resident;
        fn select(&self, _: &str, role: SegmentRole, name: &str) -> Option<Weak<Mutex<Resident>>> {
            let profile = self.profile.as_ref()?;
            profile.lock().ok()?.matches(role, name).then(|| Arc::downgrade(profile))
        }
        fn random(&mut self, dst: &mut [u8]) -> Result<(), String> {
            self.urandom
                .as_mut()
                .ok_or("entropy unavailable")?
                .read_exact(dst)
                .map_err(|_| "entropy unavailable".into())
        }
    }

    impl Env for R9Env {
        fn fill_random(&mut self, dst: &mut [u8]) {
            if self.urandom.is_none() {
                self.urandom = File::open("#c/urandom").ok();
            }
            if let Some(ref mut f) = self.urandom
                && f.read_exact(dst).is_ok()
            {
                return;
            }
            // Should never happen on r9 (`#c/urandom` is always present); mix
            // timestamp bits as a last-resort fallback so we never panic.
            let mut x = self.now_secs() as u64 ^ 0x9e37_79b9_7f4a_7c15;
            for b in dst.iter_mut() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
        }

        fn register_caphash(&mut self, hash: &[u8; SHA1_LEN]) -> bool {
            let Some(ref mut f) = self.caphash else {
                return false;
            };
            matches!(f.write(hash), Ok(n) if n == SHA1_LEN)
        }

        fn get_as_tickets(
            &mut self,
            authdom: &str,
            trbuf: &[u8; TICKREQLEN],
        ) -> Result<[u8; 2 * TICKETLEN], String> {
            let addr = self
                .resolve_auth_addr(authdom)
                .ok_or_else(|| format!("no auth server found for {authdom}"))?;
            let mut stream =
                TcpStream::connect(addr).map_err(|e| format!("authdial {addr}: {e}"))?;
            stream.write_all(trbuf).map_err(|_| PB_MSG.to_string())?;
            let mut code = [0u8; 1];
            stream.read_exact(&mut code).map_err(|_| PB_MSG.to_string())?;
            let mut out = [0u8; 2 * TICKETLEN];
            match code[0] {
                AUTH_OK => {
                    stream.read_exact(&mut out).map_err(|_| PB_MSG.to_string())?;
                    Ok(out)
                }
                AUTH_ERR => {
                    let mut errbuf = [0u8; AERRLEN];
                    stream.read_exact(&mut errbuf).map_err(|_| PB_MSG.to_string())?;
                    let end = errbuf.iter().position(|&b| b == 0).unwrap_or(AERRLEN - 1);
                    let msg = String::from_utf8_lossy(&errbuf[..end]);
                    Err(format!("remote: {msg}"))
                }
                AUTH_OKVAR => {
                    let mut lenbuf = [0u8; 5];
                    stream.read_exact(&mut lenbuf).map_err(|_| PB_MSG.to_string())?;
                    let n: usize = String::from_utf8_lossy(&lenbuf)
                        .trim()
                        .parse()
                        .map_err(|_| PB_MSG.to_string())?;
                    if n == 0 || n > out.len() {
                        return Err(PB_MSG.to_string());
                    }
                    stream.read_exact(&mut out[..n]).map_err(|_| PB_MSG.to_string())?;
                    Ok(out)
                }
                _ => Err(PB_MSG.to_string()),
            }
        }

        fn now_secs(&self) -> u32 {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs().min(u32::MAX as u64) as u32)
        }

        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            std::fs::read(path).map_err(|e| format!("{path}: {e}"))
        }

        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            std::fs::write(path, data).map_err(|e| format!("{path}: {e}"))
        }

        fn now_unix(&self) -> u64 {
            SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
        }

        fn file_mtime(&mut self, path: &str) -> Option<u64> {
            let modified = std::fs::metadata(path).ok()?.modified().ok()?;
            modified.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
        }

        fn debug_log(&mut self, line: &str) {
            eprintln!("{line}");
        }
    }

    /// `/dev/cons` with `rawon`/`rawoff` on `/dev/consctl` (Harvey `readcons`).
    struct R9Cons {
        cons: Option<File>,
        ctl: Option<File>,
    }

    impl R9Cons {
        fn open() -> Self {
            Self {
                cons: OpenOptions::new().read(true).write(true).open("/dev/cons").ok(),
                ctl: None,
            }
        }
    }

    impl Cons for R9Cons {
        fn write(&mut self, text: &str) {
            match self.cons {
                Some(ref mut f) => {
                    let _ = f.write_all(text.as_bytes());
                }
                None => eprint!("{text}"),
            }
        }

        fn read_byte(&mut self) -> Option<u8> {
            let mut b = [0u8; 1];
            match self.cons {
                Some(ref mut f) => (f.read(&mut b).ok()? == 1).then_some(b[0]),
                None => (io::stdin().read(&mut b).ok()? == 1).then_some(b[0]),
            }
        }

        fn set_raw(&mut self, raw: bool) {
            if raw {
                self.ctl = OpenOptions::new().write(true).open("/dev/consctl").ok();
                if let Some(ref mut c) = self.ctl {
                    let _ = c.write_all(b"rawon");
                }
            } else if let Some(mut c) = self.ctl.take() {
                let _ = c.write_all(b"rawoff");
            }
        }
    }

    /// `factotum -g params` (Harvey `askuser`): prompt on the console and
    /// send the key to the mounted factotum's ctl.
    fn askuser(argv0: &str, params: &str, mtpt: &str) -> ExitCode {
        let mut cons = R9Cons::open();
        let mut line = match prompt_for_key(&mut cons, params, &read_user()) {
            Ok(line) => line,
            Err(e) => {
                eprintln!("{argv0}: {e}");
                return ExitCode::FAILURE;
            }
        };
        let ctl = format!("{mtpt}/factotum/ctl");
        let sent = OpenOptions::new()
            .write(true)
            .open(&ctl)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        line.replace_range(.., &"\0".repeat(line.len()));
        match sent {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{argv0}: sending key to factotum ({ctl}): {e}");
                ExitCode::FAILURE
            }
        }
    }

    /// `auth/login user` for a multi-user CPU console (Harvey `login.c`):
    /// a per-user factotum unlocks the user's vault, the hostowner's
    /// factotum mints `hostowner@user` through a loopback `noise_ik`, and
    /// the cap goes to `#¤/capuse`.  The hostowner stays the machine.
    fn login_shell(rest: &[String]) -> ExitCode {
        let [user] = rest else {
            eprintln!("usage: login username");
            return ExitCode::FAILURE;
        };
        let fatal = |e: &dyn std::fmt::Display| {
            eprintln!("login: {e}");
            ExitCode::FAILURE
        };
        if let Err(e) = rfork_self(Rfork::RFNAMEG | Rfork::RFENVG) {
            return fatal(&e);
        }
        let mut cons = R9Cons::open();
        let Some(mut pass) = readcons(&mut cons, "Passphrase", None, true) else {
            return fatal(&"can't read cons");
        };
        let srv = format!("factotum.{user}.{}", std::process::id());
        let started = Command::new("/bin/factotum")
            .args(["-s", &srv, "-m", "/n"])
            .status()
            .map_err(|e| e.to_string())
            .and_then(|s| if s.success() { Ok(()) } else { Err(format!("factotum: {s}")) });
        if let Err(e) = started {
            return fatal(&format!("can't start factotum: {e}"));
        }
        // A spawned child gets a copy of the name space (RFNAMEG), so its
        // own mount is not ours: mount its /srv post here, as Harvey does.
        let mount_srv = |on: &str| -> Result<(), String> {
            let fd = OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!("/srv/{srv}"))
                .map_err(|e| format!("opening factotum: {e}"))?;
            mount(fd.as_fd(), None, Path::new(on), MountFlags::MBEFORE, "")
                .map_err(|e| format!("mount factotum on {on}: {e}"))
        };
        if let Err(e) = mount_srv("/n") {
            return fatal(&e);
        }
        let mut user_io = FileFactotum::new("/n");
        let mut host_io = FileFactotum::new("/mnt");
        let keys = std::fs::read_to_string(LOGIN_KEYS).map_err(|e| format!("{LOGIN_KEYS}: {e}"));
        if let Err(e) = keys.and_then(|k| load_public_keys(&mut user_io, &k)) {
            return fatal(&e);
        }
        let result = console_login(&mut user_io, &mut host_io, user, &pass);
        pass.replace_range(.., &"\0".repeat(pass.len()));
        let login = match result {
            Ok(login) => login,
            Err(e) => return fatal(&e),
        };
        if login.ok.crl_stale {
            eprintln!("login: {STALE_CRL_WARNING}");
        }
        let chuid = OpenOptions::new()
            .write(true)
            .open("#¤/capuse")
            .and_then(|mut f| f.write_all(login.cap.as_bytes()));
        if let Err(e) = chuid {
            return fatal(&format!("can't change uid: {e}"));
        }
        // Remount the user's factotum over the machine's (Harvey's
        // mountfactotum), so the session's keys are its own.
        if let Err(e) = mount_srv("/mnt") {
            return fatal(&e);
        }
        // newns's RFCNAMEG drops that mount; $factotum has it hold the post
        // and mount it before the namespace file's mesh lines.
        let home = format!("/usr/{user}");
        let mut rc = Command::new("/bin/auxtools");
        rc.args(["newns", "/bin/rc", "-li"])
            .envs(session_env(user, &srv))
            .current_dir(if Path::new(&home).is_dir() { home.as_str() } else { "/" });
        // The shell runs in its own note group (std's spawn takes RFNOTEG);
        // the login-session supervisor ends it if the user's certificate is
        // revoked or expires (login step 9).
        let mut child = match rc.spawn() {
            Ok(child) => child,
            Err(e) => return fatal(&format!("rc: {e}")),
        };
        let pid = child.id();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watch = {
            let (done, user) = (std::sync::Arc::clone(&done), user.clone());
            std::thread::spawn(move || {
                let stop = || done.load(std::sync::atomic::Ordering::SeqCst);
                let mut io = FileFactotum::new("/n");
                if let Err(e) =
                    factotum::supervise::supervise_login(&mut io, &user, pid, stop, "login")
                {
                    eprintln!("login: not supervising {}: {e}", quote(&user));
                }
            })
        };
        let status = child.wait();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = watch.join();
        match status {
            Ok(s) if s.success() => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(e) => fatal(&format!("rc: {e}")),
        }
    }

    fn session_command(args: &[String]) -> Result<(), String> {
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let current = |mode: &str, sid: &str| -> Result<String, String> {
            let listing = std::fs::read_to_string("#¤/sessions").map_err(|e| e.to_string())?;
            for line in listing.lines() {
                let mut fields = line.split_ascii_whitespace();
                if fields.next() == Some(sid) {
                    let generation = fields.next().ok_or("invalid session listing")?;
                    return Ok(format!("{mode} {sid} {generation}"));
                }
            }
            Err("no live session".into())
        };
        let cmd = match args.as_slice() {
            [] | ["list"] => {
                let listing = std::fs::read_to_string("#¤/sessions").map_err(|e| e.to_string())?;
                print!("{listing}");
                return Ok(());
            }
            ["logout"] => return post("#¤/revoke", b"self"),
            ["detach"] => {
                let binding = std::fs::read_to_string("#c/principal").map_err(|e| e.to_string())?;
                let sid = binding
                    .split_ascii_whitespace()
                    .find_map(|v| v.strip_prefix("sid="))
                    .ok_or("no principal")?;
                current("detach", sid)?
            }
            ["attach", "-w", sid] => current("window", sid)?,
            ["attach", "-f", sid] => current("fullscreen", sid)?,
            ["detach", sid, generation] => format!("detach {sid} {generation}"),
            ["attach", sid, generation, mode @ ("window" | "fullscreen")] => {
                format!("{mode} {sid} {generation}")
            }
            _ => {
                return Err(
                    "usage: session list | detach [SID GENERATION] | attach -w|-f SID | logout"
                        .into(),
                );
            }
        };
        post("#¤/sessions", cmd.as_bytes())
    }

    fn restore_job() -> Result<ExitCode, String> {
        use r9_cmdlib::auth::{Identity, live::LiveIdentity};
        use std::os::r9::process::CommandExt;
        let mut cap = Vec::new();
        io::stdin().take(1024).read_to_end(&mut cap).map_err(|e| e.to_string())?;
        if cap.len() >= 1024 || !cap.windows(11).any(|w| w == b"@principal ") {
            return Err("invalid transfer post".into());
        }
        post("#¤/capuse", &cap).map_err(|_| "transfer refused")?;
        let user = read_user();
        LiveIdentity.newns(&user, None)?;
        Err(Command::new(factotum::migration::IMAGE).env("user", &user).exec().to_string())
    }

    fn receive_job(args: &[String]) -> Result<ExitCode, String> {
        use factotum::migration::{Job, Link, image_digest, progress, snapshot_login};
        use std::net::{SocketAddr, TcpListener};
        use std::time::Duration;
        let [endpoint, config] = args else { return Err("expected IP:PORT /profile".into()) };
        let addr = endpoint.parse::<SocketAddr>().map_err(|_| "invalid listen address")?;
        if !cfg!(target_arch = "aarch64") || addr.ip().is_unspecified() || addr.port() == 0 {
            return Err("invalid destination".into());
        }
        rfork_self(Rfork::RFNAMEG | Rfork::RFNOTEG | Rfork::RFNOLEGACY)
            .map_err(|e| e.to_string())?;
        if !mark_private("factotum") {
            return Err("isolation required".into());
        }
        let agent = Resident::load(config.as_ref(), io::stdin().lock())?;
        let listener = TcpListener::bind(addr).map_err(|e| e.to_string())?;
        println!("factotum: migration listener ready");
        let (tcp, _) = listener.accept().map_err(|e| e.to_string())?;
        drop(listener);
        let mut link = Link::open(tcp, &agent, meshsession::Role::Server)?;
        link.expect(&image_digest()?)?;
        let text = link.receive(512)?;
        let snapshot = link.receive(1_048_552)?;
        let count = progress(&snapshot, 0)?;
        let id = snapshot_login(&snapshot)?;
        if text != id.to_text() {
            return Err("source principal mismatch".into());
        }
        let mut grant = link.authorize(&agent, &snapshot, id)?;
        link.send(b"prepared")?;
        link.expect(b"commit")?;
        let job = grant.install(&snapshot, Some(id), |user, _| {
            let mut once = [0; 20];
            File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut once))
                .map_err(|e| e.to_string())?;
            let to = format!(
                "{user}@principal {}",
                std::str::from_utf8(&text).map_err(|_| "invalid login")?
            );
            let (cap, hash) = factotum::cap::mkcap_with_random(&read_user(), &to, &once);
            post("#¤/caphash", &[hash.as_slice(), b"principal", &snapshot].concat())?;
            let mut job = Job(Command::new("/bin/factotum")
                .arg("restore")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?);
            job.0.stdin.take().unwrap().write_all(cap.as_bytes()).map_err(|e| e.to_string())?;
            Ok(job)
        })?;
        std::thread::sleep(Duration::from_millis(900));
        let resumed = job.snapshot()?;
        let advanced = progress(&resumed, count)?;
        if snapshot_login(&resumed)? != id || advanced <= count {
            return Err("restored job did not advance".into());
        }
        job.thaw()?;
        println!("factotum: resumed pid={} count={count} advanced={advanced}", job.0.id());
        link.send(&[id.sid.0.as_slice(), &advanced.to_le_bytes()].concat())?;
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        std::thread::spawn(move || {
            while link.expect(b"alive").is_ok() && tx.send(()).is_ok() && link.send(b"ok").is_ok() {
            }
        });
        while agent.current() && rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
        job.stop()?;
        println!("factotum: remote job reaped");
        Ok(ExitCode::SUCCESS)
    }

    fn post(path: &str, bytes: &[u8]) -> Result<(), String> {
        let mut file = OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
        if file.write(bytes).map_err(|e| e.to_string())? != bytes.len() {
            return Err("short principal write".into());
        }
        Ok(())
    }

    fn certified_login(args: &[String]) -> Result<ExitCode, String> {
        use crypto::identity::login::{ParsedLogin, SessionId};
        use r9_cmdlib::auth::{Identity, live::LiveIdentity};
        let [config, cmd, argv @ ..] = args else {
            return Err("usage: factotum login /profile /command [args...]".into());
        };
        if !Path::new(config).is_absolute() || !Path::new(cmd).is_absolute() {
            return Err("absolute paths required".into());
        }
        rfork_self(Rfork::RFNAMEG | Rfork::RFNOTEG | Rfork::RFENVG | Rfork::RFNOLEGACY)
            .map_err(|e| e.to_string())?;
        if !mark_private("factotum") {
            return Err("isolation required".into());
        }
        let from = read_user();
        let mut rand = File::open("/dev/urandom").map_err(|e| e.to_string())?;
        let mut sid = [0; 16];
        let mut once = [0; 20];
        rand.read_exact(&mut sid)
            .and_then(|_| rand.read_exact(&mut once))
            .map_err(|e| e.to_string())?;
        let input = io::stdin().as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
        let profile = Resident::load(Path::new(config), File::from(input))?;
        let (user, block) = profile.login_block(SessionId(sid))?;
        drop(profile);
        let text = ParsedLogin::decode(&block).map_err(|_| "invalid login")?.login.to_text();
        let to = format!(
            "{user}@principal {}",
            std::str::from_utf8(&text).map_err(|_| "invalid tuple")?
        );
        let (cap, hash) = factotum::cap::mkcap_with_random(&from, &to, &once);
        post("#¤/caphash", &[hash.as_slice(), b"principal", &block].concat())?;
        post("#¤/capuse", cap.as_bytes()).map_err(|_| "login refused")?;
        if read_user() != user {
            return Err("login user mismatch".into());
        }
        LiveIdentity.newns(&user, None)?;
        use std::os::r9::process::CommandExt;
        Err(Command::new(cmd)
            .args(argv)
            .env("user", &user)
            .env("home", format!("/usr/{user}"))
            .exec()
            .to_string())
    }

    fn read_user() -> String {
        match std::fs::read("/dev/user") {
            Ok(bytes) => {
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                let s = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
                if s.is_empty() { "none".to_string() } else { s }
            }
            Err(_) => "none".to_string(),
        }
    }

    fn write_hostowner(owner: &str) {
        let user = owner.split_once('@').map_or(owner, |(u, _)| u);
        if user.is_empty() {
            return;
        }
        if let Ok(mut f) = OpenOptions::new().write(true).open("#c/hostowner")
            && let Err(e) = f.write_all(user.as_bytes())
        {
            eprintln!("factotum: setting #c/hostowner to {}: {e}", quote(user));
        }
    }

    fn load_nvram_key() -> Result<String, String> {
        let path = std::env::var("nvram").unwrap_or_else(|_| "/adm/nvram".to_string());
        let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        if bytes.len() < NVRSAFE_LEN {
            return Err("nvram too short".to_string());
        }
        let safe = Nvrsafe::decode(&bytes).map_err(str::to_string)?;
        if safe.machkey.iter().all(|&b| b == 0) {
            return Err("empty nvram machkey".to_string());
        }
        let authid = String::from_utf8_lossy(&safe.authid).into_owned();
        let authdom = String::from_utf8_lossy(&safe.authdom).into_owned();
        let hex: String = safe.machkey.iter().map(|b| format!("{b:02X}")).collect();
        write_hostowner(&authid);
        Ok(format!(
            "key proto=p9sk1 user={} dom={} !hex={hex} !password=______",
            quote(&authid),
            quote(&authdom),
        ))
    }

    fn mark_private(argv0: &str) -> bool {
        let path = format!("#p/{}/ctl", std::process::id());
        let mut f = match OpenOptions::new().write(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("Warning! {argv0} can't protect itself from debugging: {e}");
                return false;
            }
        };
        let mut protected = true;
        if let Err(e) = f.write_all(b"private") {
            eprintln!("Warning! {argv0} can't protect itself from debugging: {e}");
            protected = false;
        }
        if let Err(e) = f.write_all(b"noswap") {
            eprintln!("Warning! {argv0} can't turn off swapping: {e}");
            return false;
        }
        protected
    }

    fn post_factotum_service(name: &str, fd: &impl AsRawFd) -> io::Result<File> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a service's name is one component under /srv",
            ));
        }
        let mut posting = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o666)
            .close_on_exec(true)
            .remove_on_close(true)
            .open(Path::new("/srv").join(name))?;
        write!(posting, "{}", fd.as_raw_fd())?;
        Ok(posting)
    }

    fn usage(argv0: &str) -> ExitCode {
        eprintln!(
            "usage: {argv0} [-DLSdknpu] [-a authaddr] [-m mtpt] [-s service] [-v vault] [-P profile]"
        );
        eprintln!("or    {argv0} -g 'params'");
        ExitCode::FAILURE
    }

    pub fn run() -> ExitCode {
        let mut raw_args = std::env::args();
        let argv0 = raw_args.next().unwrap_or_else(|| "factotum".to_string());
        let rest: Vec<String> = raw_args.collect();
        if let Err(e) = crate::validate_cli(&rest) {
            eprintln!("{argv0}: {e}");
            return ExitCode::FAILURE;
        }
        if rest.first().is_some_and(|s| s == "receive") {
            return receive_job(&rest[1..]).unwrap_or_else(|e| {
                eprintln!("receive: {e}");
                ExitCode::FAILURE
            });
        }
        if rest.as_slice() == ["restore"] {
            return restore_job().unwrap_or_else(|e| {
                eprintln!("restore: {e}");
                ExitCode::FAILURE
            });
        }
        if Path::new(&argv0).file_name().and_then(|n| n.to_str()) == Some("session") {
            return session_command(&rest).map(|_| ExitCode::SUCCESS).unwrap_or_else(|e| {
                eprintln!("session: {e}");
                ExitCode::FAILURE
            });
        }
        if rest.first().map(String::as_str) == Some("login") {
            return certified_login(&rest[1..]).unwrap_or_else(|e| {
                eprintln!("login: {e}");
                ExitCode::FAILURE
            });
        }
        if Path::new(&argv0).file_name().and_then(|n| n.to_str()) == Some("login") {
            return login_shell(&rest);
        }

        let mut askforkeys = true;
        let mut authaddr: Option<String> = None;
        let mut debug = false;
        let mut dopriv = true;
        let mut gflag = false;
        let mut legacy = false;
        let mut mtpt = "/mnt".to_string();
        let mut service: Option<String> = None;
        let mut sflag = false;
        let mut uflag = false;
        let mut vault: Option<String> = None;
        let mut profile = None;

        let normalized = crate::normalize_cli_args(&rest);
        let mut parser = ArgParser::new(&normalized);
        while let Some(opt) = parser.next_flag() {
            match opt {
                'D' => {}
                'P' if profile.is_none() => match parser.earg() {
                    Ok(v) if Path::new(v).is_absolute() => profile = Some(v.to_string()),
                    _ => return usage(&argv0),
                },
                'L' => legacy = true,
                'S' => {
                    askforkeys = false;
                    sflag = true;
                }
                'a' => match parser.earg() {
                    Ok(v) => authaddr = Some(v.to_string()),
                    Err(_) => return usage(&argv0),
                },
                'd' => {
                    debug = true;
                    dopriv = false;
                }
                'g' => gflag = true,
                'k' | 'n' => {}
                'm' => match parser.earg() {
                    Ok(v) => mtpt = v.to_string(),
                    Err(_) => return usage(&argv0),
                },
                'p' => dopriv = false,
                's' => match parser.earg() {
                    Ok(v) => service = Some(v.to_string()),
                    Err(_) => return usage(&argv0),
                },
                'u' => uflag = true,
                'v' => match parser.earg() {
                    Ok(v) => vault = Some(v.to_string()),
                    Err(_) => return usage(&argv0),
                },
                _ => return usage(&argv0),
            }
        }
        let operands = parser.operands();
        if profile.is_some()
            && (!dopriv
                || legacy
                || vault.is_some()
                || sflag
                || uflag
                || gflag
                || service.is_some())
        {
            return usage(&argv0);
        }
        if gflag {
            if operands.len() != 1 {
                return usage(&argv0);
            }
            return askuser(&argv0, &operands[0], &mtpt);
        }
        if !operands.is_empty() {
            return usage(&argv0);
        }

        let caphash = OpenOptions::new().write(true).open("#¤/caphash").ok();

        // The nvram machine key is the p9sk1 ticket line's: without -L it is
        // neither read nor allowed to set #c/hostowner.
        let nvram_line = if sflag && !legacy {
            eprintln!(
                "factotum warning: -S nvram key is the legacy ticket line; ignored without -L"
            );
            None
        } else if sflag {
            match load_nvram_key() {
                Ok(line) => Some(line),
                Err(e) => {
                    eprintln!("factotum warning: cannot read nvram: {e}");
                    None
                }
            }
        } else {
            if uflag && let Ok(u) = std::env::var("user") {
                write_hostowner(&u);
            }
            None
        };

        let owner = read_user();
        let mut config = FactotumConfig::new(owner);
        config.askforkeys = askforkeys;
        config.sflag = sflag;
        config.debug = debug;
        config.legacy = legacy;
        let mut fs = FactotumFs::new(config, R9Env::new(caphash, authaddr));
        if let Some(line) = nvram_line
            && let Err(e) = fs.ctl_write(&line)
        {
            eprintln!("factotum warning: cannot add nvram key: {e}");
        }
        // Harvey's secstore start-up loop, for the local vault: an empty
        // passphrase starts factotum without the vault's keys.
        if let Some(ref path) = vault {
            let mut cons = R9Cons::open();
            match unlock_prompt(&mut cons, path, |pass| fs.unlock_vault(path, pass).map(|_| ())) {
                Ok(()) => {}
                Err(e) => eprintln!("factotum warning: vault {path} not unlocked: {e}"),
            }
        }

        let (server_end, client_end) = match io::pipe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{argv0}: pipe: {e}");
                return ExitCode::FAILURE;
            }
        };
        let conn = File::from(OwnedFd::from(server_end));

        let posting = match service {
            Some(ref svc) => match post_factotum_service(svc, &client_end) {
                Ok(f) => Some(f),
                Err(e) => {
                    eprintln!("{argv0}: post /srv/{svc}: {e}");
                    return ExitCode::FAILURE;
                }
            },
            None => None,
        };

        let mut conn_opt = Some(conn);
        let mut client_opt = Some(client_end);
        let mut fs_opt = Some(fs);
        let mut posting_opt = posting;

        // SAFETY: `factotum` is strictly single-threaded from process entry
        // through this call (no threads have been spawned and no >= 2 MiB
        // shared-segment allocations have been made), so the forked daemon
        // child inherits a consistent allocator and file-descriptor table.
        let fork_res = unsafe {
            fork(|| {
                drop(client_opt.take());
                // RFC §10.3: factotum is mandatory RFNOLEGACY alongside
                // private/noswap — it must never touch a cleartext link.
                if let Err(e) = rfork_self(Rfork::RFNAMEG | Rfork::RFNOTEG | Rfork::RFNOLEGACY) {
                    eprintln!("{argv0}: rfork_self(RFNOLEGACY): {e}");
                    std::process::exit(1);
                }
                if dopriv && !mark_private(&argv0) && profile.is_some() {
                    std::process::exit(1);
                }
                let mut child_conn = conn_opt.take().expect("server pipe end");
                let mut child_fs = fs_opt.take().expect("factotum fs");
                if let Some(path) = profile.as_deref() {
                    let Ok(input) = io::stdin().as_fd().try_clone_to_owned() else {
                        std::process::exit(1);
                    };
                    let Ok(resident) = Resident::load(Path::new(path), File::from(input)) else {
                        eprintln!("factotum: certified profile refused");
                        std::process::exit(1);
                    };
                    child_fs.env_mut().profile = Some(Arc::new(Mutex::new(resident)));
                    child_fs = child_fs.with_noise();
                }
                let child_posting = posting_opt.take();
                let code = match r9_9p::serve(&mut child_conn, &mut child_fs) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("{argv0}: 9P serve: {e}");
                        1
                    }
                };
                // Keep `/srv/<service>` alive until the 9P loop finishes.
                drop(child_posting);
                std::process::exit(code);
            })
        };

        if let Err(e) = fork_res {
            eprintln!("{argv0}: fork: {e}");
            return ExitCode::FAILURE;
        }

        // Parent closes its server end and mounts the client end on `mtpt`.
        // `mount` performs `Tversion` + `Tattach` synchronously against the
        // live child so `/mnt/factotum` is ready before the parent exits 0.
        drop(conn_opt.take());
        drop(fs_opt.take());
        let client_end = client_opt.take().expect("client pipe end");
        if let Err(e) = mount(client_end.as_fd(), None, Path::new(&mtpt), MountFlags::MBEFORE, "") {
            eprintln!("{argv0}: mount {mtpt}: {e}");
            return ExitCode::FAILURE;
        }
        drop(client_end);
        drop(posting_opt.take());
        ExitCode::SUCCESS
    }
}

#[cfg(target_os = "r9")]
fn main() -> std::process::ExitCode {
    r9_shell::run()
}

#[cfg(not(target_os = "r9"))]
fn main() -> std::process::ExitCode {
    eprintln!("factotum shell is r9-only; run host unit tests with `cargo test --lib`");
    std::process::ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rejects_legacy_dash_two_and_v3_subcommands() {
        for bad in [
            vec!["-2", "/profile"],
            vec!["-2/profile"],
            vec!["receive-v3", "ip:1", "/profile"],
            vec!["restore-v3"],
            vec!["login-v3", "/profile", "/bin/cat"],
            vec!["--profile-v2", "/profile"],
        ] {
            assert!(validate_cli(&args(&bad)).is_err(), "{bad:?}");
        }
        for good in [
            vec!["-P", "/profile"],
            vec!["--profile", "/profile"],
            vec!["--profile=/profile"],
            vec!["receive", "ip:1", "/profile"],
            vec!["restore"],
            vec!["login", "/profile", "/bin/cat"],
        ] {
            assert!(validate_cli(&args(&good)).is_ok(), "{good:?}");
        }
        assert_eq!(
            normalize_cli_args(&args(&["--profile=/p", "-s", "x"])),
            args(&["-P", "/p", "-s", "x"])
        );
        assert_eq!(
            normalize_cli_args(&args(&["--profile", "/p"])),
            args(&["-P", "/p"])
        );
    }
}
