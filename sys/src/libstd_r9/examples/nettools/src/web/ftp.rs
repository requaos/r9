//! FTP: the reply codec, `ftpd`, the `ftpfs` 9P view, and TFTP.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

use r9_9p::{Fid, Handler, Qid, Stat, DMDIR, DMREAD, DMWRITE, Result as PResult};

use r9_cmdlib::auth::{AuthRpc, Chalstate, FactotumRpc, Identity, auth_challenge};
use r9_cmdlib::quote;

use crate::cli::Args;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub code: u16,
    pub text: Vec<String>,
}

impl Reply {
    pub fn message(&self) -> String {
        self.text.join(" ")
    }
}

/// Read one FTP reply, including a multi-line `ddd-` form.
pub fn read_reply(reader: &mut dyn BufRead) -> Result<Reply, String> {
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
        return Err("ftp: connection closed".into());
    }
    let line = line.trim_end_matches(['\r', '\n']);
    if line.len() < 3 {
        return Err(format!("ftp: short reply {line:?}"));
    }
    let code: u16 = line[..3].parse().map_err(|_| format!("ftp: bad reply {line:?}"))?;
    let mut text = vec![line.get(4..).unwrap_or("").to_string()];
    if line.as_bytes().get(3) == Some(&b'-') {
        loop {
            let mut more = String::new();
            if reader.read_line(&mut more).map_err(|e| e.to_string())? == 0 {
                break;
            }
            let more = more.trim_end_matches(['\r', '\n']).to_string();
            let done = more.starts_with(&format!("{code} "));
            text.push(more.get(4..).unwrap_or(&more).to_string());
            if done {
                break;
            }
        }
    }
    Ok(Reply { code, text })
}

pub fn command(name: &str) -> String {
    format!("{name}\r\n")
}

pub fn user(name: &str) -> String {
    format!("USER {name}\r\n")
}

pub fn pass(name: &str) -> String {
    format!("PASS {name}\r\n")
}

pub fn pasv_command() -> String {
    "PASV\r\n".into()
}

pub fn retr(path: &str) -> String {
    format!("RETR {path}\r\n")
}

pub fn stor(path: &str) -> String {
    format!("STOR {path}\r\n")
}

pub fn list(path: &str) -> String {
    if path.is_empty() {
        "LIST\r\n".into()
    } else {
        format!("LIST {path}\r\n")
    }
}

/// Parse `227 Entering Passive Mode (h1,h2,h3,h4,p1,p2)`.
pub fn parse_pasv(text: &str) -> Option<(String, u16)> {
    let start = text.find('(')? + 1;
    let end = text[start..].find(')')? + start;
    let nums: Vec<u16> = text[start..end].split(',').filter_map(|n| n.trim().parse().ok()).collect();
    if nums.len() != 6 {
        return None;
    }
    Some((
        format!("{}.{}.{}.{}", nums[0], nums[1], nums[2], nums[3]),
        nums[4] * 256 + nums[5],
    ))
}

/// Parse `229 Entering Extended Passive Mode (|||port|)`.
pub fn parse_epsv(text: &str) -> Option<u16> {
    let start = text.find('(')? + 1;
    let end = text[start..].find(')')? + start;
    text[start..end].trim_matches('|').parse().ok()
}

/// A control-channel client, enough for `ftpfs`.
pub struct FtpClient {
    pub control: TcpStream,
    pub reader: BufReader<TcpStream>,
}

impl FtpClient {
    pub fn connect(host: &str, port: u16) -> Result<FtpClient, String> {
        let control = TcpStream::connect((host, port)).map_err(|e| format!("ftp connect: {e}"))?;
        let reader = BufReader::new(control.try_clone().map_err(|e| e.to_string())?);
        let mut c = FtpClient { control, reader };
        let hello = c.read()?;
        if hello.code / 100 != 2 {
            return Err(format!("ftp: {}", hello.message()));
        }
        Ok(c)
    }

    pub fn read(&mut self) -> Result<Reply, String> {
        read_reply(&mut self.reader)
    }

    pub fn send(&mut self, cmd: &str) -> Result<Reply, String> {
        self.control.write_all(cmd.as_bytes()).map_err(|e| e.to_string())?;
        self.read()
    }

    pub fn login(&mut self, user_name: &str, password: &str) -> Result<(), String> {
        let r = self.send(&user(user_name))?;
        if r.code == 230 {
            return Ok(());
        }
        if r.code / 100 != 3 {
            return Err(format!("ftp: {}", r.message()));
        }
        let r = self.send(&pass(password))?;
        if r.code / 100 != 2 {
            return Err(format!("ftp: {}", r.message()));
        }
        Ok(())
    }

    fn data_connection(&mut self) -> Result<TcpStream, String> {
        let r = self.send(&pasv_command())?;
        if r.code != 227 {
            return Err(format!("ftp: {}", r.message()));
        }
        let (host, port) = parse_pasv(&r.message()).ok_or("ftp: bad PASV reply")?;
        TcpStream::connect((host.as_str(), port)).map_err(|e| format!("ftp data: {e}"))
    }

    pub fn retr(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let mut data = self.data_connection()?;
        let r = self.send(&retr(path))?;
        if r.code / 100 != 1 {
            return Err(format!("ftp: {}", r.message()));
        }
        let mut out = Vec::new();
        data.read_to_end(&mut out).map_err(|e| e.to_string())?;
        let done = self.read()?;
        if done.code / 100 != 2 {
            return Err(format!("ftp: {}", done.message()));
        }
        Ok(out)
    }

    pub fn dir(&mut self, path: &str) -> Result<String, String> {
        let mut data = self.data_connection()?;
        let r = self.send(&list(path))?;
        if r.code / 100 != 1 {
            return Err(format!("ftp: {}", r.message()));
        }
        let mut out = String::new();
        data.read_to_string(&mut out).map_err(|e| e.to_string())?;
        let _ = self.read()?;
        Ok(out)
    }
}

fn sanitize(root: &Path, name: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in name.trim_start_matches('/').split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// ftpd.c's default namespace for none.
pub const NONENS: &str = "/lib/namespace.ftp";

/// ftpd's flags (ftpd.c:193-212).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FtpdOpts {
    /// `-a`, `-A`, `-e`: anonymous (none) logins allowed.
    pub anon_ok: bool,
    /// `-A`: only anonymous logins.
    pub anon_only: bool,
    /// `-e`: every login is anonymous.
    pub anon_everybody: bool,
    /// `-n file`: none's namespace.
    pub namespace: String,
}

impl Default for FtpdOpts {
    fn default() -> Self {
        Self { anon_ok: false, anon_only: false, anon_everybody: false, namespace: NONENS.into() }
    }
}

/// Parse ftpd's command line.
pub fn parse_ftpd_opts(args: &[String]) -> Result<FtpdOpts, String> {
    let a = Args::parse(args, "n")?;
    Ok(FtpdOpts {
        anon_ok: a.has('a') || a.has('A') || a.has('e'),
        anon_only: a.has('A'),
        anon_everybody: a.has('e'),
        namespace: a.value('n').unwrap_or(NONENS).into(),
    })
}

/// The USER/PASS state machine (ftpd.c usercmd/passcmd/loginuser).
pub struct FtpLogin<'a, A: AuthRpc, F: FnMut() -> Result<A, String>> {
    opts: FtpdOpts,
    rpc: F,
    id: &'a mut dyn Identity,
    user: String,
    ch: Option<Chalstate<A>>,
    pub logged_in: bool,
    pub isnone: bool,
    pub root: PathBuf,
}

impl<'a, A: AuthRpc, F: FnMut() -> Result<A, String>> FtpLogin<'a, A, F> {
    pub fn new(opts: FtpdOpts, rpc: F, id: &'a mut dyn Identity) -> Self {
        Self { opts, rpc, id, user: String::new(), ch: None, logged_in: false, isnone: false, root: PathBuf::from("/") }
    }

    fn loginuser(&mut self, user: &str, nsfile: Option<&str>, gotoslash: bool) -> String {
        if let Some(ns) = nsfile
            && self.id.newns(user, Some(ns)).is_err()
        {
            return "530 Not logged in: login out of service".into();
        }
        self.root = if gotoslash { PathBuf::from("/") } else { std::env::current_dir().unwrap_or_else(|_| "/".into()) };
        self.logged_in = true;
        "230 Logged in".into()
    }

    /// `USER name`.
    pub fn usercmd(&mut self, name: &str) -> String {
        if self.logged_in {
            return format!("530 Already logged in as {}", self.user);
        }
        if name.is_empty() {
            return "530 user command needs user name".into();
        }
        let name = name.strip_prefix(':').unwrap_or(name);
        self.user = name.chars().take(64).collect();
        if self.user == "anonymous" || self.user == "ftp" || self.opts.anon_everybody {
            self.user = "none".into();
        }
        if self.user == "Administrator" || self.user == "admin" {
            return "530 go away, script kiddie".into();
        }
        if self.user == "*none" {
            if !self.opts.anon_ok {
                return "530 Not logged in: anonymous disallowed".into();
            }
            return self.login_none();
        }
        if self.user == "none" {
            if !self.opts.anon_ok {
                return "530 Not logged in: anonymous disallowed".into();
            }
            return "331 Send email address as password".into();
        }
        if self.opts.anon_only {
            return "530 Not logged in: anonymous access only".into();
        }
        self.ch = None;
        let params = format!("proto=p9cr role=server user={}", quote(&self.user));
        match (self.rpc)().and_then(|rpc| auth_challenge(rpc, &params)) {
            Ok(ch) => {
                let reply = format!("331 encrypt challenge, {}, as a password", ch.chal_text());
                self.ch = Some(ch);
                reply
            }
            Err(e) => format!("421 {e}"),
        }
    }

    fn login_none(&mut self) -> String {
        // listen runs Harvey's ftpd as none already; r9's must become none itself.
        if self.id.become_none().is_err() {
            return "530 Not logged in: login out of service".into();
        }
        self.isnone = true;
        let ns = self.opts.namespace.clone();
        self.loginuser("none", Some(&ns), true)
    }

    /// `PASS response`.
    pub fn passcmd(&mut self, response: &str) -> String {
        if self.logged_in {
            return format!("530 Already logged in as {}", self.user);
        }
        if self.user == "none" || self.user == "*none" {
            if !self.opts.anon_ok {
                return "530 Not logged in: anonymous disallowed".into();
            }
            return self.login_none();
        }
        let Some(ch) = self.ch.take() else {
            return "531 Send user id before encrypted challenge".into();
        };
        let ai = match ch.respond(None, response.as_bytes()) {
            Ok(ai) => ai,
            Err(e) => return format!("530 Not logged in: {e}"),
        };
        let user = self.user.clone();
        let namefile = format!("/usr/{user}/lib/namespace.ftp");
        let ns = if Path::new(&namefile).exists() { namefile } else { "/lib/namespace".into() };
        if let Err(e) = r9_cmdlib::auth::auth_chuid(&ai, Some(&ns), self.id) {
            return format!("530 Not logged in: {e}");
        }
        self.loginuser(&user, None, false)
    }
}

/// `ftpd [-aAde] [-n namespace] [netdir]`: run by listen with the control
/// connection on fds 0 and 1.
pub fn cmd_ftpd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let opts = match parse_ftpd_opts(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "ftpd: {e}");
            return 2;
        }
    };
    let (rd, mut wr) = match r9_cmdlib::auth::live::call_pair() {
        Ok(pair) => pair,
        Err(e) => {
            let _ = writeln!(stderr, "ftpd: {e}");
            return 1;
        }
    };
    let mut id = r9_cmdlib::auth::live::LiveIdentity;
    let mut login = FtpLogin::new(opts, FactotumRpc::open, &mut id);
    serve_ftp(&mut BufReader::new(rd), &mut wr, &mut login);
    0
}

const NEED_LOGIN: &str = "530 Sod off, service requires login\r\n";

/// One control conversation.
pub fn serve_ftp<A: AuthRpc, F: FnMut() -> Result<A, String>>(
    reader: &mut dyn BufRead,
    control: &mut dyn Write,
    login: &mut FtpLogin<'_, A, F>,
) {
    let _ = control.write_all(b"220 Plan 9 FTP server ready\r\n");
    loop {
        let Some(line) = read_line(reader) else { return };
        let (verb, arg) = match line.split_once(' ') {
            Some((v, a)) => (v.to_ascii_uppercase(), a.trim().to_string()),
            None => (line.to_ascii_uppercase(), String::new()),
        };
        let open = matches!(verb.as_str(), "USER" | "PASS" | "QUIT" | "NOOP" | "SYST");
        if !open && !login.logged_in {
            let _ = control.write_all(NEED_LOGIN.as_bytes());
            continue;
        }
        match verb.as_str() {
            "USER" => {
                let _ = write!(control, "{}\r\n", login.usercmd(&arg));
            }
            "PASS" => {
                let _ = write!(control, "{}\r\n", login.passcmd(&arg));
            }
            "QUIT" => {
                let _ = control.write_all(b"221 bye\r\n");
                return;
            }
            "NOOP" => {
                let _ = control.write_all(b"200 NOOP ok\r\n");
            }
            "SYST" => {
                let _ = control.write_all(b"215 UNIX Type: L8 Version: Plan 9\r\n");
            }
            "TYPE" => {
                let _ = control.write_all(b"200 type set\r\n");
            }
            "PWD" | "XPWD" => {
                let _ = control.write_all(b"257 \"/\"\r\n");
            }
            "CWD" => {
                let _ = control.write_all(b"250 directory changed\r\n");
            }
            "PASV" => match passive_listener() {
                Ok((listener, port)) => {
                    let ip = listener.local_addr().map(|a| a.ip().to_string()).unwrap_or_else(|_| "127.0.0.1".into());
                    let octets: Vec<String> = ip.split('.').map(str::to_string).collect();
                    let reply = format!(
                        "227 Entering Passive Mode ({},{},{},{},{},{})\r\n",
                        octets.first().unwrap_or(&"127".into()),
                        octets.get(1).unwrap_or(&"0".into()),
                        octets.get(2).unwrap_or(&"0".into()),
                        octets.get(3).unwrap_or(&"1".into()),
                        port / 256,
                        port % 256
                    );
                    let _ = control.write_all(reply.as_bytes());
                    let root = login.root.clone();
                    handle_passive(control, reader, listener, &root, login.isnone);
                }
                Err(e) => {
                    let _ = writeln!(control, "425 {e}\r");
                }
            },
            "RETR" | "LIST" | "STOR" => {
                let _ = control.write_all(b"425 use PASV first\r\n");
            }
            _ => {
                let _ = control.write_all(b"502 command not implemented\r\n");
            }
        }
    }
}

fn passive_listener() -> Result<(TcpListener, u16), String> {
    let listener = TcpListener::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    Ok((listener, port))
}

fn handle_passive(control: &mut dyn Write, reader: &mut dyn BufRead, listener: TcpListener, root: &Path, isnone: bool) {
    // The client sends RETR/LIST/STOR after the PASV reply; handle the
    // command that arrives on the control channel next.
    let Some(line) = read_line(reader) else { return };
    let (verb, arg) = line.split_once(' ').map(|(v, a)| (v.to_ascii_uppercase(), a.trim().to_string())).unwrap_or((line.to_ascii_uppercase(), String::new()));
    if verb == "STOR" && isnone && !arg.starts_with("/incoming/") {
        let _ = control.write_all(b"550 Permission denied\r\n");
        return;
    }
    let _ = control.write_all(b"150 opening data connection\r\n");
    let Ok((mut data, _)) = listener.accept() else {
        let _ = control.write_all(b"425 data connection failed\r\n");
        return;
    };
    match verb.as_str() {
        "RETR" => {
            if let Some(path) = sanitize(root, &arg)
                && let Ok(bytes) = std::fs::read(path) {
                    let _ = data.write_all(&bytes);
                }
        }
        "LIST" => {
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                for n in names {
                    let _ = writeln!(data, "{n}\r");
                }
            }
        }
        "STOR" => {
            if let Some(path) = sanitize(root, &arg) {
                let mut bytes = Vec::new();
                let _ = data.read_to_end(&mut bytes);
                let _ = std::fs::write(path, bytes);
            }
        }
        _ => {}
    }
    drop(data);
    let _ = control.write_all(b"226 transfer complete\r\n");
}

fn read_line(reader: &mut dyn BufRead) -> Option<String> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

#[derive(Debug, Default)]
pub struct FtpFs {
    pub host: String,
    pub user: String,
    pub password: String,
    pub path: String,
    pub data: Vec<u8>,
    pub error: Option<String>,
}

impl FtpFs {
    pub fn set_url(&mut self, text: &str) -> Result<(), String> {
        // ftp://user:pass@host/path
        let rest = text.strip_prefix("ftp://").ok_or("ftpfs: URL must be ftp://")?;
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (creds, host) = authority.rsplit_once('@').unwrap_or(("", authority));
        let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
        self.host = host.to_string();
        self.user = if user.is_empty() { "anonymous".into() } else { user.into() };
        self.password = password.into();
        self.path = format!("/{path}");
        self.data.clear();
        Ok(())
    }

    pub fn fetch(&mut self) -> Result<(), String> {
        let mut c = FtpClient::connect(&self.host, 21)?;
        c.login(&self.user, &self.password)?;
        self.data = c.retr(&self.path)?;
        Ok(())
    }
}

fn qid(path: u64) -> Qid {
    Qid { r#type: Qid::QTFILE, vers: 0, path }
}

fn dir_qid() -> Qid {
    Qid { r#type: Qid::QTDIR, vers: 0, path: 0 }
}

impl Handler for FtpFs {
    type Aux = ();

    fn name(&self) -> &str {
        "ftpfs"
    }

    fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> PResult<Qid> {
        fid.qid = dir_qid();
        Ok(fid.qid)
    }

    fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> PResult<Qid> {
        let path = match name {
            b"url" | b"ctl" => 1,
            b"data" | b"file" => 2,
            b"error" => 3,
            b".." | b"." => return Ok(fid.qid),
            _ => return Err("file does not exist".into()),
        };
        fid.qid = qid(path);
        Ok(fid.qid)
    }

    fn open(&mut self, fid: &mut Fid<()>, mode: u8) -> PResult<(Qid, u32)> {
        if fid.qid.r#type & Qid::QTDIR != 0 && mode & 3 != r9_9p::OREAD {
            return Err("permission denied".into());
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> PResult<usize> {
        if fid.qid.r#type & Qid::QTDIR != 0 {
            return Ok(0);
        }
        if fid.qid.path == 2 && self.data.is_empty()
            && let Err(e) = self.fetch() {
                self.error = Some(e);
            }
        let text: Vec<u8> = match fid.qid.path {
            1 => format!("ftp://{}:{}@{}{}", self.user, self.password, self.host, self.path).into_bytes(),
            2 => self.data.clone(),
            3 => self.error.clone().unwrap_or_default().into_bytes(),
            _ => Vec::new(),
        };
        let start = (offset.max(0) as usize).min(text.len());
        let n = (text.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&text[start..start + n]);
        Ok(n)
    }

    fn write(&mut self, _fid: &mut Fid<()>, _offset: i64, data: &[u8]) -> PResult<u32> {
        let text = String::from_utf8_lossy(data);
        self.set_url(text.trim()).map_err(|e| e.to_string())?;
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<()>) -> PResult<Stat> {
        Ok(Stat {
            qid: fid.qid,
            mode: if fid.qid.r#type & Qid::QTDIR != 0 { DMDIR | DMREAD | DMWRITE } else { DMREAD },
            length: self.data.len() as i64,
            name: b"ftp".to_vec(),
            uid: b"ftp".to_vec(),
            gid: b"ftp".to_vec(),
            muid: b"ftp".to_vec(),
            ..Stat::default()
        })
    }
}

/// ftpfs.c's mount: `/n/ftp` unless `-m`, `MREPL|MCREATE`, never posted.
pub fn ftpfs_post(a: &Args) -> r9_9p::postmount::Post {
    let mtpt = a.value('m').unwrap_or("/n/ftp");
    r9_9p::postmount::Post::new(None, Some(mtpt), r9_9p::postmount::MREPL | r9_9p::postmount::MCREATE)
}

/// `ftpfs [-/dqnt] [-a password] [-e ext] [-k keyspec] [-m mtpt] [-o os]
/// [-r root] system`: system's FTP tree served on a pipe and mounted
/// `MREPL|MCREATE` on `/n/ftp` (ftpfs.c).  The login is anonymous, with
/// `-a`'s password; r9 has no factotum login here.
pub fn cmd_ftpfs(args: &[String], stderr: &mut dyn Write) -> i32 {
    let (child, args) = r9_9p::postmount::split_child(args);
    let a = match Args::parse(args, "aekmor") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ftpfs: {e}");
            return 2;
        }
    };
    let Some(system) = a.operand(0).filter(|_| a.operands.len() == 1) else {
        let _ = writeln!(
            stderr,
            "usage: ftpfs [-/dqnt] [-a passwd] [-m mountpoint] [-e ext] [-k keyspec] [-o os] [-r remroot] system"
        );
        return 2;
    };
    let root = a.value('r').unwrap_or("").trim_start_matches('/');
    let password = a.value('a').unwrap_or("");
    let mut fs = FtpFs::default();
    if let Err(e) = fs.set_url(&format!("ftp://anonymous:{password}@{system}/{root}")) {
        let _ = writeln!(stderr, "{e}");
        return 2;
    }
    if let Some(child) = child {
        let served = r9_9p::postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
        return crate::web::fs::finish("ftpfs", served, stderr);
    }
    let started = r9_9p::postmount::start_tool(&ftpfs_post(&a), "ftpfs", crate::canonical, args);
    crate::web::fs::finish("ftpfs", started, stderr)
}

// ---- TFTP ----------------------------------------------------------------

pub const TFTP_RRQ: u16 = 1;
pub const TFTP_WRQ: u16 = 2;
pub const TFTP_DATA: u16 = 3;
pub const TFTP_ACK: u16 = 4;
pub const TFTP_ERROR: u16 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tftp {
    Rrq { file: String, mode: String, options: Vec<(String, String)> },
    Wrq { file: String, mode: String, options: Vec<(String, String)> },
    Data { block: u16, data: Vec<u8> },
    Ack { block: u16 },
    Error { code: u16, message: String },
}

impl Tftp {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Tftp::Rrq { file, mode, options } | Tftp::Wrq { file, mode, options } => {
                let op = if matches!(self, Tftp::Rrq { .. }) { TFTP_RRQ } else { TFTP_WRQ };
                out.extend_from_slice(&op.to_be_bytes());
                out.extend_from_slice(file.as_bytes());
                out.push(0);
                out.extend_from_slice(mode.as_bytes());
                out.push(0);
                for (k, v) in options {
                    out.extend_from_slice(k.as_bytes());
                    out.push(0);
                    out.extend_from_slice(v.as_bytes());
                    out.push(0);
                }
            }
            Tftp::Data { block, data } => {
                out.extend_from_slice(&TFTP_DATA.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
                out.extend_from_slice(data);
            }
            Tftp::Ack { block } => {
                out.extend_from_slice(&TFTP_ACK.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
            }
            Tftp::Error { code, message } => {
                out.extend_from_slice(&TFTP_ERROR.to_be_bytes());
                out.extend_from_slice(&code.to_be_bytes());
                out.extend_from_slice(message.as_bytes());
                out.push(0);
            }
        }
        out
    }

    pub fn decode(b: &[u8]) -> Option<Tftp> {
        if b.len() < 4 {
            return None;
        }
        let op = u16::from_be_bytes([b[0], b[1]]);
        match op {
            TFTP_RRQ | TFTP_WRQ => {
                let mut fields = b[2..].split(|x| *x == 0);
                let file = String::from_utf8_lossy(fields.next()?).into_owned();
                let mode = String::from_utf8_lossy(fields.next()?).into_owned();
                let rest: Vec<&[u8]> = fields.filter(|f| !f.is_empty()).collect();
                let options = rest
                    .chunks_exact(2)
                    .map(|p| (String::from_utf8_lossy(p[0]).into_owned(), String::from_utf8_lossy(p[1]).into_owned()))
                    .collect();
                if op == TFTP_RRQ {
                    Some(Tftp::Rrq { file, mode, options })
                } else {
                    Some(Tftp::Wrq { file, mode, options })
                }
            }
            TFTP_DATA => {
                let block = u16::from_be_bytes([b[2], b[3]]);
                Some(Tftp::Data { block, data: b[4..].to_vec() })
            }
            TFTP_ACK => Some(Tftp::Ack { block: u16::from_be_bytes([b[2], b[3]]) }),
            TFTP_ERROR => {
                let code = u16::from_be_bytes([b[2], b[3]]);
                let message = String::from_utf8_lossy(&b[4..]).trim_end_matches('\0').to_string();
                Some(Tftp::Error { code, message })
            }
            _ => None,
        }
    }
}

/// Serve RRQ/WRQ on an already-bound socket.
pub fn serve_tftp_socket(sock: UdpSocket, root: &Path, one: bool) -> std::io::Result<()> {
    let mut buf = vec![0u8; 65536];
    loop {
        let Ok((n, peer)) = sock.recv_from(&mut buf) else { continue };
        let Some(req) = Tftp::decode(&buf[..n]) else { continue };
        let result = match req {
            Tftp::Rrq { file, .. } => serve_rrq(&sock, peer, root, &file),
            Tftp::Wrq { file, .. } => serve_wrq(&sock, peer, root, &file),
            _ => Ok(()),
        };
        if let Err(e) = result {
            let _ = sock.send_to(&Tftp::Error { code: 1, message: e }.encode(), peer);
        }
        if one {
            return Ok(());
        }
    }
}

/// `tftpd [-a addr] [-r root] [-1]`: serve RRQ/WRQ from a directory.
pub fn cmd_tftpd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "ar") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "tftpd: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:69");
    let root = PathBuf::from(a.value('r').unwrap_or("."));
    let sock = match UdpSocket::bind(addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "tftpd: bind {addr}: {e}");
            return 1;
        }
    };
    match serve_tftp_socket(sock, &root, a.has('1')) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "tftpd: {e}");
            1
        }
    }
}

fn serve_rrq(sock: &UdpSocket, peer: std::net::SocketAddr, root: &Path, file: &str) -> Result<(), String> {
    let Some(path) = sanitize(root, file) else { return Err("bad file name".into()) };
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut block = 1u16;
    let mut sent = 0;
    loop {
        let end = (sent + 512).min(data.len());
        let chunk = &data[sent..end];
        let pkt = Tftp::Data { block, data: chunk.to_vec() }.encode();
        let mut acked = false;
        for _ in 0..4 {
            sock.send_to(&pkt, peer).map_err(|e| e.to_string())?;
            sock.set_read_timeout(Some(Duration::from_millis(500))).ok();
            let mut buf = [0u8; 1024];
            if let Ok((n, from)) = sock.recv_from(&mut buf)
                && from == peer
                    && let Some(Tftp::Ack { block: b }) = Tftp::decode(&buf[..n])
                        && b == block {
                            acked = true;
                            break;
                        }
        }
        if !acked {
            return Err("timeout".into());
        }
        sent = end;
        if chunk.len() < 512 {
            return Ok(());
        }
        block = block.wrapping_add(1);
    }
}

fn serve_wrq(sock: &UdpSocket, peer: std::net::SocketAddr, root: &Path, file: &str) -> Result<(), String> {
    let Some(path) = sanitize(root, file) else { return Err("bad file name".into()) };
    let mut data = Vec::new();
    let mut expect = 1u16;
    sock.send_to(&Tftp::Ack { block: 0 }.encode(), peer).map_err(|e| e.to_string())?;
    loop {
        sock.set_read_timeout(Some(Duration::from_secs(3))).ok();
        let mut buf = [0u8; 65536];
        let (n, from) = sock.recv_from(&mut buf).map_err(|e| e.to_string())?;
        if from != peer {
            continue;
        }
        match Tftp::decode(&buf[..n]) {
            Some(Tftp::Data { block, data: chunk }) if block == expect => {
                data.extend_from_slice(&chunk);
                sock.send_to(&Tftp::Ack { block }.encode(), peer).map_err(|e| e.to_string())?;
                if chunk.len() < 512 {
                    std::fs::write(path, data).map_err(|e| e.to_string())?;
                    return Ok(());
                }
                expect = expect.wrapping_add(1);
            }
            Some(Tftp::Data { block, .. }) => {
                let _ = sock.send_to(&Tftp::Ack { block }.encode(), peer);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_cmdlib::auth::mock::{NoFactotum, RecordingIdentity, ScriptRpc};
    use r9_cmdlib::auth::{AuthInfo, encode_authinfo};

    fn session<A: AuthRpc>(opts: FtpdOpts, rpc: impl FnMut() -> Result<A, String>, id: &mut RecordingIdentity, input: &str) -> String {
        let mut login = FtpLogin::new(opts, rpc, id);
        let mut out = Vec::new();
        serve_ftp(&mut input.as_bytes(), &mut out, &mut login);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn ftpd_has_no_default_account() {
        let mut id = RecordingIdentity::default();
        let out = session(FtpdOpts::default(), || Ok(NoFactotum), &mut id, "USER ftp\r\nPASS ftp\r\nLIST\r\n");
        assert!(out.contains("530 Not logged in: anonymous disallowed"), "{out}");
        assert!(!out.contains("230"), "{out}");
        assert!(out.contains("530 Sod off, service requires login"), "{out}");
        let out = session(FtpdOpts::default(), || Ok(NoFactotum), &mut id, "USER anonymous\r\nPASS x@y\r\n");
        assert!(!out.contains("230"), "{out}");
        assert_eq!(id.nones, 0);
        assert!(id.namespaces.is_empty());
    }

    #[test]
    fn ftpd_refuses_real_users_without_factotum() {
        let mut id = RecordingIdentity::default();
        let out = session(FtpdOpts::default(), || Ok(NoFactotum), &mut id, "USER glenda\r\nPASS \r\nPASS secret\r\nRETR /etc/passwd\r\n");
        assert!(out.contains("421 "), "{out}");
        assert!(out.contains("531 Send user id before encrypted challenge"), "{out}");
        assert!(!out.contains("230"), "{out}");
        assert!(id.caps.is_empty());
        let out = session(FtpdOpts::default(), || Ok(NoFactotum), &mut id, "USER admin\r\n");
        assert!(out.contains("530 go away"), "{out}");
    }

    #[test]
    fn ftpd_anonymous_needs_dash_a_and_becomes_none_in_namespace_ftp() {
        let opts = parse_ftpd_opts(&["-a".into()]).unwrap();
        let mut id = RecordingIdentity::default();
        let out = session(opts.clone(), || Ok(NoFactotum), &mut id, "USER anonymous\r\nPASS me@there\r\n");
        assert!(out.contains("331 Send email address as password"), "{out}");
        assert!(out.contains("230 Logged in"), "{out}");
        assert_eq!(id.nones, 1);
        assert_eq!(id.namespaces, [("none".to_string(), Some(NONENS.to_string()))]);

        let mut broken = RecordingIdentity { fail_newns: true, ..RecordingIdentity::default() };
        let out = session(opts.clone(), || Ok(NoFactotum), &mut broken, "USER ftp\r\nPASS x\r\nLIST\r\n");
        assert!(out.contains("530 Not logged in: login out of service"), "{out}");
        assert!(out.contains("530 Sod off"), "{out}");
        let mut stuck = RecordingIdentity { fail_none: true, ..RecordingIdentity::default() };
        let out = session(opts, || Ok(NoFactotum), &mut stuck, "USER ftp\r\nPASS x\r\n");
        assert!(!out.contains("230"), "{out}");

        let only = parse_ftpd_opts(&["-A".into()]).unwrap();
        let out = session(only, || Ok(NoFactotum), &mut id, "USER glenda\r\n");
        assert!(out.contains("530 Not logged in: anonymous access only"), "{out}");
    }

    #[test]
    fn ftpd_challenge_response_logs_a_real_user_in() {
        let ai = AuthInfo { cuid: "norbert".into(), suid: "glenda".into(), cap: "glenda@norbert@k".into(), secret: vec![] };
        let mut ok_ai = b"ok ".to_vec();
        ok_ai.extend_from_slice(&encode_authinfo(&ai));
        let rpc = ScriptRpc::new()
            .expect("start", b"proto=p9cr role=server user=norbert", b"ok")
            .expect("read", b"", b"ok 31337")
            .expect("write", b"5ca1ab1e", b"ok")
            .expect("read", b"", b"done")
            .expect("authinfo", b"", &ok_ai);
        let mut rpc = Some(rpc);
        let mut id = RecordingIdentity::default();
        let out = session(FtpdOpts::default(), move || rpc.take().ok_or("used".to_string()), &mut id, "USER norbert\r\nPASS 5ca1ab1e\r\n");
        assert!(out.contains("331 encrypt challenge, 31337, as a password"), "{out}");
        assert!(out.contains("230 Logged in"), "{out}");
        assert_eq!(id.caps, ["glenda@norbert@k"]);
        assert_eq!(id.namespaces, [("norbert".to_string(), Some("/lib/namespace".to_string()))]);
    }

    #[test]
    fn replies_parse_single_and_multi_line() {
        let mut r = std::io::Cursor::new(b"220 hello\r\n".to_vec());
        assert_eq!(read_reply(&mut r).unwrap().code, 220);
        let mut r = std::io::Cursor::new(b"220-first\r\nsecond\r\n220 last\r\n".to_vec());
        let reply = read_reply(&mut r).unwrap();
        assert_eq!(reply.code, 220);
        assert_eq!(reply.text.len(), 3);
    }

    #[test]
    fn passive_replies_parse() {
        assert_eq!(parse_pasv("227 Entering Passive Mode (10,0,0,1,4,1)"), Some(("10.0.0.1".into(), 1025)));
        assert_eq!(parse_epsv("229 Entering Extended Passive Mode (|||6446|)"), Some(6446));
    }

    #[test]
    fn ftp_client_reads_a_file() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let data_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let data_addr = data_listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut control, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(control.try_clone().unwrap());
            let _ = control.write_all(b"220 ready\r\n");
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                if line.starts_with("USER") {
                    let _ = control.write_all(b"331 pass\r\n");
                } else if line.starts_with("PASS") {
                    let _ = control.write_all(b"230 ok\r\n");
                } else if line.starts_with("PASV") {
                    let p = data_addr.port();
                    let _ = control.write_all(format!("227 (127,0,0,1,{},{})\r\n", p / 256, p % 256).as_bytes());
                    let (mut data, _) = data_listener.accept().unwrap();
                    let mut cmd = String::new();
                    reader.read_line(&mut cmd).unwrap();
                    let _ = control.write_all(b"150 data\r\n");
                    data.write_all(b"file body").unwrap();
                    drop(data);
                    let _ = control.write_all(b"226 done\r\n");
                } else if line.starts_with("QUIT") {
                    return;
                }
            }
        });
        let mut c = FtpClient::connect("127.0.0.1", addr.port()).unwrap();
        c.login("u", "p").unwrap();
        assert_eq!(c.retr("/x").unwrap(), b"file body");
        drop(c);
        server.join().unwrap();
    }

    #[test]
    fn tftp_packets_round_trip() {
        let r = Tftp::Rrq { file: "a".into(), mode: "octet".into(), options: vec![("blksize".into(), "1024".into())] };
        assert_eq!(Tftp::decode(&r.encode()).unwrap(), r);
        let d = Tftp::Data { block: 7, data: vec![1, 2, 3] };
        assert_eq!(Tftp::decode(&d.encode()).unwrap(), d);
        assert_eq!(Tftp::decode(&Tftp::Ack { block: 7 }.encode()).unwrap(), Tftp::Ack { block: 7 });
    }

    #[test]
    fn tftpd_serves_a_file() {
        let dir = std::env::temp_dir().join(format!("nettools-tftp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f"), vec![7u8; 600]).unwrap();
        let server_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server_sock.local_addr().unwrap();
        let root = dir.clone();
        let server = std::thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            let (n, peer) = server_sock.recv_from(&mut buf).unwrap();
            if let Some(Tftp::Rrq { file, .. }) = Tftp::decode(&buf[..n]) {
                serve_rrq(&server_sock, peer, &root, &file).unwrap();
            }
        });
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        client.send_to(&Tftp::Rrq { file: "f".into(), mode: "octet".into(), options: vec![] }.encode(), addr).unwrap();
        let mut out = Vec::new();
        let mut expect = 1u16;
        loop {
            let mut buf = [0u8; 1024];
            let (n, from) = client.recv_from(&mut buf).unwrap();
            match Tftp::decode(&buf[..n]) {
                Some(Tftp::Data { block, data }) if block == expect => {
                    out.extend_from_slice(&data);
                    client.send_to(&Tftp::Ack { block }.encode(), from).unwrap();
                    if data.len() < 512 {
                        break;
                    }
                    expect += 1;
                }
                _ => break,
            }
        }
        server.join().unwrap();
        assert_eq!(out.len(), 600);
        assert_eq!(out[0], 7);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
