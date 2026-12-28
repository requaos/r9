//! `rx` and `rexexec`: canonical protected-profile remote execution.
//!
//! The sealed application stream carries CMD, STDIN/STDIN_EOF,
//! STDOUT/STDERR and EXIT records. Authentication and admission go through
//! `meshsession`'s protected-profile raw exchange and `cpusrv`'s canonical
//! byte-session handoff; there is no legacy fallback.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpusrv::admission::listener::Profile;
use cpusrv::admission::Service;
use crypto::identity::{Domain, Principal, Uid};
use meshsession::segmented::stream::{self, CancelToken, InterruptHandle, Options};
use meshsession::segmented::Rpc;
use meshsession::{Guard, Role, SealedReader, SealedStream, SealedWriter};

/// ndb/common's rexexec port (17007 is exportfs).
pub const REXEXEC_PORT: u16 = 17009;

/// The canonical raw service/aname for remote execution.
pub const REXEC_ANAME: &str = "rexec";
pub const REXEC_SERVICE: &str = "rexec";

/// Canonical group labels resolved through the signed directory/policy.
pub const REXEC_GROUP: &str = "cpu_access";
/// The import service group label.
pub const IMPORT_GROUP: &str = "import";

pub const RX_USAGE: &str =
    "usage: rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host command...";
pub const REXEXEC_USAGE: &str =
    "usage: rexexec dom=<domain> service=rexec user=<account> uid=<u64> profile=<profile> rpc=<absolute-rpc> publication=<directory> receipt=<file> witness=<64hex> node_digest=<64hex> epoch_floor=<nonzero>";

pub type Hangup = Arc<dyn Fn() + Send + Sync>;

const IDLE_GUARD: Duration = Duration::from_millis(100);
const OUTPUT_JOIN_GRACE: Duration = Duration::from_millis(500);
const CLIENT_STDIN_JOIN_GRACE: Duration = Duration::from_millis(100);
const CHILD_REAP_GRACE: Duration = Duration::from_secs(2);

/// The records rx and rexexec exchange inside the sealed stream.
pub mod wire {
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Mutex};

    pub const CMD: u8 = 1;
    pub const STDIN: u8 = 2;
    pub const STDIN_EOF: u8 = 3;
    pub const STDOUT: u8 = 4;
    pub const STDERR: u8 = 5;
    pub const EXIT: u8 = 6;
    pub const MAX: usize = 64 * 1024;

    fn valid_kind(kind: u8) -> bool {
        matches!(kind, CMD | STDIN | STDIN_EOF | STDOUT | STDERR | EXIT)
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    fn write_record<W: Write + ?Sized>(w: &mut W, kind: u8, data: &[u8]) -> io::Result<()> {
        if !valid_kind(kind) {
            return Err(invalid("invalid rx record kind"));
        }
        if data.len() > MAX {
            return Err(invalid("rx record too long"));
        }
        let mut head = [0u8; 5];
        head[0] = kind;
        head[1..].copy_from_slice(&(data.len() as u32).to_le_bytes());
        w.write_all(&head)?;
        w.write_all(data)?;
        w.flush()
    }

    /// Write control records singly and stream data in records of at most 64 KiB.
    pub fn put_one<W: Write + ?Sized>(w: &mut W, kind: u8, data: &[u8]) -> io::Result<()> {
        if !valid_kind(kind) {
            return Err(invalid("invalid rx record kind"));
        }
        if matches!(kind, CMD | STDIN_EOF | EXIT) {
            return write_record(w, kind, data);
        }
        if data.is_empty() {
            return write_record(w, kind, &[]);
        }
        for chunk in data.chunks(MAX) {
            write_record(w, kind, chunk)?;
        }
        Ok(())
    }

    /// Write stream data in records of at most 64 KiB.
    pub fn put<W: Write + ?Sized>(w: &mut W, kind: u8, data: &[u8]) -> io::Result<()> {
        put_one(w, kind, data)
    }

    /// The next record; `None` at the stream's end.
    pub fn get<R: Read + ?Sized>(r: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
        let mut head = [0u8; 5];
        match r.read(&mut head[..1])? {
            0 => return Ok(None),
            _ => r.read_exact(&mut head[1..])?,
        }
        let kind = head[0];
        if !valid_kind(kind) {
            return Err(invalid("invalid rx record kind"));
        }
        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > MAX {
            return Err(invalid("rx record too long"));
        }
        let mut data = vec![0u8; len];
        r.read_exact(&mut data)?;
        Ok(Some((kind, data)))
    }

    /// One kind of record, written through a shared writer.
    pub struct Out<W> {
        pub w: Arc<Mutex<W>>,
        pub kind: u8,
    }

    impl<W: Write> Write for Out<W> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.is_empty() {
                return Ok(0);
            }
            let mut w = self.w.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            put(&mut *w, self.kind, data)?;
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let mut w = self.w.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            w.flush()
        }
    }

    /// The remote standard input: `STDIN` records to `STDIN_EOF`.
    pub struct In<R> {
        pub r: R,
        pub buf: Vec<u8>,
        pub at: usize,
        pub done: bool,
    }

    impl<R: Read> Read for In<R> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while self.at == self.buf.len() {
                if self.done {
                    return match get(&mut self.r)? {
                        None => Ok(0),
                        Some((kind, _)) => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("rx record {kind} after stdin eof"),
                        )),
                    };
                }
                match get(&mut self.r)? {
                    Some((STDIN, data)) => {
                        self.buf = data;
                        self.at = 0;
                    }
                    Some((STDIN_EOF, data)) if data.is_empty() => self.done = true,
                    Some((STDIN_EOF, _)) => return Err(invalid("malformed stdin eof")),
                    Some((kind, _)) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("rx record {kind} in the input"),
                        ));
                    }
                    None => self.done = true,
                }
            }
            let n = out.len().min(self.buf.len() - self.at);
            out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }
}

/// Where a dial goes: `net!host!port`, `net!host`, `host:port` or `host`.
pub fn dial_parts(dial: &str, default_port: u16) -> Result<(String, u16), String> {
    if dial.is_empty() || dial.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("malformed dial address: {dial}"));
    }
    let port_of = |p: &str| -> Result<u16, String> {
        if p.is_empty() {
            return Err("bad port: empty".into());
        }
        p.parse::<u16>().map_err(|_| format!("bad port: {p}"))
    };
    let parts: Vec<&str> = dial.split('!').collect();
    match parts.as_slice() {
        [one] => {
            if one.is_empty() {
                return Err(format!("malformed dial address: {dial}"));
            }
            if let Some(inner) = one.strip_prefix('[') {
                if let Some((host, port)) = inner.split_once("]:") {
                    if host.is_empty() {
                        return Err(format!("malformed dial address: {dial}"));
                    }
                    return Ok((host.to_string(), port_of(port)?));
                }
            }
            match one.rsplit_once(':') {
                Some((h, p)) if !h.is_empty() && !h.contains(':') => {
                    Ok((h.to_string(), port_of(p)?))
                }
                _ => Ok((one.to_string(), default_port)),
            }
        }
        [net, host] => {
            if net.is_empty() || host.is_empty() {
                return Err(format!("malformed dial address: {dial}"));
            }
            Ok((host.to_string(), default_port))
        }
        [net, host, port] => {
            if net.is_empty() || host.is_empty() || port.is_empty() {
                return Err(format!("malformed dial address: {dial}"));
            }
            Ok((host.to_string(), port_of(port)?))
        }
        _ => Err(format!("malformed dial address: {dial}")),
    }
}

/// Connect, with `default_port` for a bare host.
pub fn connect_port(dial: &str, default_port: u16) -> Result<TcpStream, String> {
    let (host, port) = dial_parts(dial, default_port)?;
    TcpStream::connect((host.as_str(), port)).map_err(|e| format!("connect {dial}: {e}"))
}

fn valid_domain_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 253 || !name.is_ascii() {
        return false;
    }
    for label in name.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || !bytes[0].is_ascii_alphanumeric()
            || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
            || !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    true
}

/// The domain this factotum serves: its `mesh_id role=server` key's `dom=`.
pub fn server_domain(ctl: &str) -> Option<String> {
    ctl.lines().find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let has = |w: &str| words.contains(&w);
        if !(has("proto=mesh_id") && has("role=server")) {
            return None;
        }
        words
            .iter()
            .find_map(|w| w.strip_prefix("dom="))
            .filter(|d| valid_domain_name(d))
            .map(str::to_string)
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RxConfig {
    pub claimed_user: String,
    pub profile: String,
    pub host: String,
    pub port: u16,
    pub command: String,
}

fn valid_principal_name(name: &str) -> bool {
    crypto::identity::valid_name(name)
}

fn parse_keyspec(value: &str) -> Result<(String, Option<String>), String> {
    let mut profile = None;
    let mut user = None;
    let tokens: Vec<&str> = value.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("empty key specification".into());
    }
    for token in tokens {
        let (name, val) = token
            .split_once('=')
            .ok_or_else(|| format!("malformed key attribute: {token}"))?;
        if name.is_empty() || val.is_empty() {
            return Err(format!("malformed key attribute: {token}"));
        }
        match name {
            "profile" => {
                if profile.replace(val.to_string()).is_some() {
                    return Err("duplicate profile attribute".into());
                }
            }
            "user" => {
                if user.replace(val.to_string()).is_some() {
                    return Err("duplicate user attribute".into());
                }
            }
            other => return Err(format!("unsupported key attribute: {other}")),
        }
    }
    let profile = profile.ok_or("exactly one -k profile=<name> is required")?;
    stream::profile(&profile).map_err(|_| "invalid profile".to_string())?;
    Ok((profile, user))
}

impl RxConfig {
    pub fn user(&self) -> &str {
        &self.claimed_user
    }

    pub fn parse(args: &[String], local_user: &str) -> Result<RxConfig, String> {
        let mut claimed: Option<String> = None;
        let mut keyspec: Option<String> = None;
        let mut operands: Vec<String> = Vec::new();
        let mut end_flags = false;
        let mut i = 0usize;
        while i < args.len() {
            let arg = &args[i];
            if !end_flags && arg == "--" {
                end_flags = true;
                i += 1;
                continue;
            }
            if !end_flags && arg.starts_with('-') && arg != "-" {
                let mut chars = arg[1..].char_indices();
                let (_, flag) = chars.next().ok_or("invalid flag")?;
                let rest_at = 1 + flag.len_utf8();
                let rest = &arg[rest_at..];
                match flag {
                    'l' => {
                        if claimed.is_some() {
                            return Err("duplicate -l".into());
                        }
                        let value = if rest.is_empty() {
                            i += 1;
                            args.get(i).cloned().ok_or("flag -l needs a value")?
                        } else {
                            rest.to_string()
                        };
                        claimed = Some(value);
                    }
                    'k' => {
                        if keyspec.is_some() {
                            return Err("duplicate -k".into());
                        }
                        let value = if rest.is_empty() {
                            i += 1;
                            args.get(i).cloned().ok_or("flag -k needs a value")?
                        } else {
                            rest.to_string()
                        };
                        if value.is_empty() {
                            return Err("empty key specification".into());
                        }
                        keyspec = Some(value);
                    }
                    'e' | 'T' | 'r' => {
                        return Err(format!("flag -{flag} is not supported"));
                    }
                    other => return Err(format!("unknown flag -{other}")),
                }
                i += 1;
                if flag == 'k'
                    && let Some(spec) = keyspec.as_mut()
                {
                    while i < args.len() {
                        let next = &args[i];
                        if next.starts_with('-') || !next.contains('=') {
                            break;
                        }
                        spec.push(' ');
                        spec.push_str(next);
                        i += 1;
                    }
                }
                continue;
            }
            operands.extend(args[i..].iter().cloned());
            break;
        }

        let claimed_user = claimed.unwrap_or_else(|| local_user.to_string());
        if !valid_principal_name(&claimed_user) {
            return Err("invalid claimed user".into());
        }
        let spec = keyspec.ok_or("exactly one -k profile=<name> is required")?;
        let (profile, key_user) = parse_keyspec(&spec)?;
        if let Some(key_user) = key_user {
            if !valid_principal_name(&key_user) {
                return Err("invalid user attribute".into());
            }
            if key_user != claimed_user {
                return Err("user= does not match the claimed user".into());
            }
        }

        let Some(target) = operands.first() else {
            return Err(RX_USAGE.into());
        };
        if operands.len() < 2 {
            return Err("no command".into());
        }
        let command = operands[1..].join(" ");
        if command.is_empty() || command.trim().is_empty() {
            return Err("no command".into());
        }
        if command.contains('\0') {
            return Err("invalid NUL in command".into());
        }
        if command.len() > wire::MAX {
            return Err("command exceeds the 65536-byte record limit".into());
        }
        let (host, port) = dial_parts(target, REXEXEC_PORT)?;
        Ok(RxConfig { claimed_user, profile, host, port, command })
    }
}

pub fn parse_rx_config(args: &[String], local_user: &str) -> Result<RxConfig, String> {
    RxConfig::parse(args, local_user)
}

pub fn parse_rx_args(args: &[String]) -> Result<RxConfig, String> {
    RxConfig::parse(args, &meshsession::local_user())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RexecConfig {
    pub domain: String,
    pub service: Service,
    pub user: String,
    pub uid: u64,
    pub profile: String,
    pub rpc: String,
    pub publication: String,
    pub receipt: String,
    pub witness: [u8; 32],
    pub node_digest: [u8; 32],
    pub epoch_floor: u16,
}

fn absolute_clean_path(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains('\0') || !value.starts_with('/') {
        return Err("absolute clean path required".into());
    }
    let rest = &value[1..];
    if !rest.is_empty()
        && rest.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("absolute clean path required".into());
    }
    Ok(value.to_string())
}

fn public_hex32(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 || !value.is_ascii() {
        return Err("64 hex digits required".into());
    }
    meshsession::crl::hex32(value)
        .filter(|v| *v != [0; 32])
        .ok_or_else(|| "invalid public value".into())
}

impl RexecConfig {
    pub fn dom(&self) -> &str {
        &self.domain
    }

    pub fn parse(args: &[String]) -> Result<RexecConfig, String> {
        let mut domain = None;
        let mut service = None;
        let mut user = None;
        let mut uid = None;
        let mut profile = None;
        let mut rpc = None;
        let mut publication = None;
        let mut receipt = None;
        let mut witness = None;
        let mut node_digest = None;
        let mut epoch_floor = None;

        let set = |slot: &mut Option<_>, name: &str, value: &str| -> Result<(), String> {
            if value.is_empty() {
                return Err(format!("empty {name}"));
            }
            if slot.replace(value.to_string()).is_some() {
                return Err(format!("repeated {name}"));
            }
            Ok(())
        };

        for arg in args {
            let (name, value) = arg
                .split_once('=')
                .ok_or_else(|| format!("positional operand or malformed field: {arg}"))?;
            match name {
                "dom" => {
                    if !valid_domain_name(value) {
                        return Err("invalid domain".into());
                    }
                    set(&mut domain, "dom", value)?;
                }
                "service" => {
                    if value != "rexec" {
                        return Err("invalid service".into());
                    }
                    set(&mut service, "service", value)?;
                }
                "user" => {
                    if !valid_principal_name(value) || value == "root" {
                        return Err("invalid mapped account".into());
                    }
                    set(&mut user, "user", value)?;
                }
                "uid" => {
                    if uid.is_some() {
                        return Err("repeated uid".into());
                    }
                    let parsed: Uid = value.parse().map_err(|_| "invalid uid".to_string())?;
                    uid = Some(parsed.get());
                }
                "profile" => {
                    stream::profile(value).map_err(|_| "invalid profile".to_string())?;
                    set(&mut profile, "profile", value)?;
                }
                "rpc" => {
                    let path = absolute_clean_path(value)?;
                    if rpc.replace(path).is_some() {
                        return Err("repeated rpc".into());
                    }
                }
                "publication" => {
                    let path = absolute_clean_path(value)?;
                    if publication.replace(path).is_some() {
                        return Err("repeated publication".into());
                    }
                }
                "receipt" => {
                    let path = absolute_clean_path(value)?;
                    if receipt.replace(path).is_some() {
                        return Err("repeated receipt".into());
                    }
                }
                "witness" => {
                    let parsed = public_hex32(value)?;
                    if witness.replace(parsed).is_some() {
                        return Err("repeated witness".into());
                    }
                }
                "node_digest" => {
                    let parsed = public_hex32(value)?;
                    if node_digest.replace(parsed).is_some() {
                        return Err("repeated node_digest".into());
                    }
                }
                "epoch_floor" => {
                    if epoch_floor.is_some() {
                        return Err("repeated epoch_floor".into());
                    }
                    let parsed: u16 =
                        value.parse().map_err(|_| "invalid epoch_floor".to_string())?;
                    if parsed == 0 {
                        return Err("epoch_floor must be nonzero".into());
                    }
                    epoch_floor = Some(parsed);
                }
                "addr" | "crl" | "required_groups" | "factotum_rpc" | "root" | "node"
                | "mask" | "key" | "keyspec" => {
                    return Err(format!("legacy or unsupported field: {name}"));
                }
                other => return Err(format!("unknown configuration field: {other}")),
            }
        }

        let missing = |name: &str| format!("missing {name}");
        let config = RexecConfig {
            domain: domain.ok_or_else(|| missing("dom"))?,
            service: Service::Rexec,
            user: user.ok_or_else(|| missing("user"))?,
            uid: uid.ok_or_else(|| missing("uid"))?,
            profile: profile.ok_or_else(|| missing("profile"))?,
            rpc: rpc.ok_or_else(|| missing("rpc"))?,
            publication: publication.ok_or_else(|| missing("publication"))?,
            receipt: receipt.ok_or_else(|| missing("receipt"))?,
            witness: witness.ok_or_else(|| missing("witness"))?,
            node_digest: node_digest.ok_or_else(|| missing("node_digest"))?,
            epoch_floor: epoch_floor.ok_or_else(|| missing("epoch_floor"))?,
        };
        Ok(config)
    }

    pub fn profile(&self) -> Result<Profile, String> {
        let uid = Uid::new(self.uid).map_err(|_| "invalid uid".to_string())?;
        Ok(Profile {
            publication: PathBuf::from(&self.publication),
            receipt: PathBuf::from(&self.receipt),
            witness_key: self.witness,
            node_digest: self.node_digest,
            domain: Domain::from_name(&self.domain),
            user: self.user.clone(),
            uid,
            name: self.profile.clone(),
            service: Service::Rexec,
            export_root: None,
            epoch_floor: self.epoch_floor,
        })
    }
}

pub fn parse_rexec_config(args: &[String]) -> Result<RexecConfig, String> {
    RexecConfig::parse(args)
}

pub fn parse_rexexec_args(args: &[String]) -> Result<RexecConfig, String> {
    RexecConfig::parse(args)
}

pub fn parse_rexexec_config(args: &[String]) -> Result<RexecConfig, String> {
    RexecConfig::parse(args)
}

pub fn parse_rexec_args(args: &[String]) -> Result<RexecConfig, String> {
    RexecConfig::parse(args)
}

struct SplitIo<R, W> {
    r: R,
    w: W,
}

impl<R: Read, W: Write> Read for SplitIo<R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.r.read(buf)
    }
}

impl<R, W: Write> Write for SplitIo<R, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

struct LazyTcp {
    host: String,
    port: u16,
    stream: Option<TcpStream>,
    interrupt: Arc<Mutex<Option<TcpStream>>>,
}

impl LazyTcp {
    fn new(host: String, port: u16) -> Self {
        Self { host, port, stream: None, interrupt: Arc::new(Mutex::new(None)) }
    }

    fn interrupt_handle(&self) -> InterruptHandle {
        let slot = Arc::clone(&self.interrupt);
        InterruptHandle::new(move || {
            if let Ok(guard) = slot.lock()
                && let Some(stream) = guard.as_ref()
            {
                let _ = stream.shutdown(Shutdown::Both);
            }
        })
    }

    fn connected(&mut self) -> io::Result<&mut TcpStream> {
        if self.stream.is_none() {
            let host = self.host.clone();
            let port = self.port;
            let stream =
                TcpStream::connect((host.as_str(), port)).map_err(io::Error::other)?;
            let _ = stream.set_read_timeout(Some(stream::DEFAULT_TIMEOUT));
            let _ = stream.set_write_timeout(Some(stream::DEFAULT_TIMEOUT));
            if let Ok(clone) = stream.try_clone()
                && let Ok(mut slot) = self.interrupt.lock()
            {
                *slot = Some(clone);
            }
            self.stream = Some(stream);
        }
        Ok(self.stream.as_mut().expect("connected"))
    }

    fn into_stream(mut self) -> Result<TcpStream, String> {
        let stream = self.stream.take().ok_or_else(|| "dial did not open a connection".to_string())?;
        let _ = stream.set_read_timeout(None);
        let _ = stream.set_write_timeout(None);
        Ok(stream)
    }
}

impl Read for LazyTcp {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.connected()?.read(buf)
    }
}

impl Write for LazyTcp {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.connected()?.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Some(stream) => stream.flush(),
            None => Ok(()),
        }
    }
}

fn forward_stdin<W: Write>(
    mut stdin: Box<dyn Read + Send>,
    writer: Arc<Mutex<SealedWriter<W>>>,
    stopped: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; wire::MAX];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if stopped.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut w) = writer.lock() else { return };
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if wire::put_one(&mut *w, wire::STDIN, &buf[..n]).is_err() {
            return;
        }
    }
    if stopped.load(Ordering::Acquire) {
        return;
    }
    if let Ok(mut w) = writer.lock() {
        let _ = wire::put_one(&mut *w, wire::STDIN_EOF, &[]);
        let _ = w.close_write();
    }
}

#[allow(clippy::too_many_arguments)]
fn rx_after_session<R, W>(
    session: stream::ClientSession,
    reader: R,
    writer: W,
    config: &RxConfig,
    stdin: Box<dyn Read + Send>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    interrupt: Option<InterruptHandle>,
) -> Result<i32, String>
where
    R: Read,
    W: Write + Send + 'static,
{
    if config.command.is_empty()
        || config.command.trim().is_empty()
        || config.command.contains('\0')
        || config.command.len() > wire::MAX
    {
        return Err("invalid command length".into());
    }
    let sealed = session.sealed(reader, writer);
    let (mut srd, mut wr) = sealed.split();
    wire::put_one(&mut wr, wire::CMD, config.command.as_bytes())
        .map_err(|e| format!("sending command: {e}"))?;
    let out = Arc::new(Mutex::new(wr));
    let stopped = Arc::new(AtomicBool::new(false));
    let in_handle = {
        let out = Arc::clone(&out);
        let stopped = Arc::clone(&stopped);
        thread::spawn(move || forward_stdin(stdin, out, stopped))
    };

    let mut seen_exit: Option<i32> = None;
    let mut failure: Option<String> = None;
    loop {
        match wire::get(&mut srd) {
            Ok(Some((wire::STDOUT, data))) => {
                if seen_exit.is_some() {
                    failure = Some("record after exit status".into());
                    break;
                }
                if let Err(e) = stdout.write_all(&data).and_then(|_| stdout.flush()) {
                    failure = Some(format!("stdout: {e}"));
                    break;
                }
            }
            Ok(Some((wire::STDERR, data))) => {
                if seen_exit.is_some() {
                    failure = Some("record after exit status".into());
                    break;
                }
                if let Err(e) = stderr.write_all(&data).and_then(|_| stderr.flush()) {
                    failure = Some(format!("stderr: {e}"));
                    break;
                }
            }
            Ok(Some((wire::EXIT, data))) => {
                if seen_exit.is_some() {
                    failure = Some("multiple exit records".into());
                    break;
                }
                if data.len() != 4 {
                    failure = Some("malformed exit status".into());
                    break;
                }
                seen_exit =
                    Some(i32::from_le_bytes([data[0], data[1], data[2], data[3]]));
            }
            Ok(Some((kind, _))) => {
                failure = Some(format!("unexpected record {kind}"));
                break;
            }
            Ok(None) => {
                if seen_exit.is_none() {
                    failure = Some("connection closed before the exit status".into());
                }
                break;
            }
            Err(e) => {
                failure = Some(e.to_string());
                break;
            }
        }
    }

    stopped.store(true, Ordering::Release);
    if let Ok(mut w) = out.lock() {
        let _ = w.close_write();
    }
    if let Some(handle) = &interrupt {
        handle.interrupt();
    }
    drop(srd);
    let deadline = Instant::now() + CLIENT_STDIN_JOIN_GRACE;
    while !in_handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    if in_handle.is_finished() {
        let _ = in_handle.join();
    }
    drop(out);
    match failure {
        Some(e) => Err(e),
        None => seen_exit.ok_or_else(|| "missing exit status".to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
fn rx_with_profile_impl<R, W, F>(
    reader: R,
    writer: W,
    rpc: Rpc<F>,
    config: &RxConfig,
    stdin: Box<dyn Read + Send>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    interrupt: Option<InterruptHandle>,
) -> Result<i32, String>
where
    R: Read,
    W: Write + Send + 'static,
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
{
    let mut io = SplitIo { r: reader, w: writer };
    let session = match &interrupt {
        Some(handle) => {
            let options =
                Options::new(Instant::now() + stream::DEFAULT_TIMEOUT, CancelToken::new())
                    .with_interrupt(handle.clone());
            stream::dial_with(
                &mut io,
                rpc,
                &config.profile,
                REXEC_SERVICE,
                &config.claimed_user,
                &options,
            )?
        }
        None => stream::dial(
            &mut io,
            rpc,
            &config.profile,
            REXEC_SERVICE,
            &config.claimed_user,
        )?,
    };
    let SplitIo { r, w } = io;
    rx_after_session(session, r, w, config, stdin, stdout, stderr, interrupt)
}

/// Run the sealed client side over an already-authenticated stream.
#[allow(clippy::too_many_arguments)]
pub fn rx_with_profile<R, W, F>(
    reader: R,
    writer: W,
    rpc: Rpc<F>,
    config: &RxConfig,
    stdin: Box<dyn Read + Send>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<i32, String>
where
    R: Read,
    W: Write + Send + 'static,
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
{
    rx_with_profile_impl(reader, writer, rpc, config, stdin, stdout, stderr, None)
}

#[cfg(unix)]
pub fn rx_over_unix<F>(
    stream: &std::os::unix::net::UnixStream,
    rpc: Rpc<F>,
    config: &RxConfig,
    stdin: Box<dyn Read + Send>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<i32, String>
where
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
{
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    let interrupt = InterruptHandle::unix(stream);
    rx_with_profile_impl(
        reader,
        writer,
        rpc,
        config,
        stdin,
        stdout,
        stderr,
        Some(interrupt),
    )
}

fn production_stdin() -> Result<Box<dyn Read + Send>, String> {
    let path = if cfg!(target_os = "r9") { "#d/0" } else { "/dev/fd/0" };
    let file = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| format!("stdin {path}: {e}"))?;
    Ok(Box::new(file))
}

/// `rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host command...`
pub fn cmd_rx(
    args: &[String],
    _stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let config = match parse_rx_args(args) {
        Ok(config) => config,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 2;
        }
    };
    let fail = |stderr: &mut dyn Write, e: String| {
        let _ = writeln!(stderr, "rx: {e}");
        1
    };
    let rpc_file = match meshsession::factotum::FileRpc::open(meshsession::FACTOTUM_RPC) {
        Ok(file) => file,
        Err(e) => return fail(stderr, e),
    };
    let rpc = match meshsession::line_rpc(rpc_file, 4096) {
        Ok(rpc) => rpc,
        Err(e) => return fail(stderr, e.to_string()),
    };
    let mut lazy = LazyTcp::new(config.host.clone(), config.port);
    let interrupt = lazy.interrupt_handle();
    let options = Options::timeout(stream::DEFAULT_TIMEOUT).with_interrupt(interrupt.clone());
    let session = match stream::dial_with(
        &mut lazy,
        rpc,
        &config.profile,
        REXEC_SERVICE,
        &config.claimed_user,
        &options,
    ) {
        Ok(session) => session,
        Err(e) => return fail(stderr, e),
    };
    let stream = match lazy.into_stream() {
        Ok(stream) => stream,
        Err(e) => return fail(stderr, e),
    };
    let reader = match stream.try_clone() {
        Ok(reader) => reader,
        Err(e) => return fail(stderr, e.to_string()),
    };
    let stdin = match production_stdin() {
        Ok(stdin) => stdin,
        Err(e) => return fail(stderr, e),
    };
    match rx_after_session(
        session,
        reader,
        stream,
        &config,
        stdin,
        stdout,
        stderr,
        Some(interrupt),
    ) {
        Ok(status) => status,
        Err(e) => fail(stderr, e),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RexecCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: String,
    pub user: String,
}

impl RexecCommand {
    pub fn env_value(&self, name: &str) -> Option<&str> {
        self.env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// A spawned command's process and pipes.
pub trait RexecChild: Send {
    fn pid(&self) -> u32;
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>>;
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
    fn try_wait(&mut self) -> Result<Option<i32>, String>;
    fn kill(&mut self);
}

/// Per-call process/namespace operations.
pub trait RexecOs {
    fn current_user(&mut self) -> Result<String, String>;
    fn newns(&mut self, user: &str) -> Result<(), String>;
    fn nolegacy(&mut self) -> Result<(), String>;
    fn spawn(&mut self, command: &RexecCommand) -> Result<Box<dyn RexecChild>, String>;
    fn log(&mut self, _line: &str) {}
    fn interrupt(&self) -> Option<InterruptHandle> {
        None
    }
}

/// Production implementation over init/r9 std process and namespace APIs.
pub struct RcRunner {
    diagnostics: Option<File>,
    interrupt: Option<InterruptHandle>,
}

impl RcRunner {
    pub fn new(diagnostics: File) -> Self {
        Self { diagnostics: Some(diagnostics), interrupt: None }
    }

    pub fn null() -> Self {
        Self { diagnostics: None, interrupt: None }
    }

    pub fn with_interrupt(mut self, interrupt: InterruptHandle) -> Self {
        self.interrupt = Some(interrupt);
        self
    }
}

impl Default for RcRunner {
    fn default() -> Self {
        Self::null()
    }
}

impl RexecOs for RcRunner {
    fn current_user(&mut self) -> Result<String, String> {
        let user = meshsession::local_user();
        if user.is_empty() || user == "none" {
            return Err("current account unavailable".into());
        }
        Ok(user)
    }

    fn newns(&mut self, user: &str) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            let report = init::newns::load(&mut init::newns::LiveNamespace, user, None)
                .map_err(|e| format!("newns {user}: {e}"))?;
            for line in report.errors {
                self.log(&format!("newns: {line}"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = user;
            Err("newns: a new namespace is an r9 target's".into())
        }
    }

    fn nolegacy(&mut self) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            cpusrv::namespace_spawn::enter_nolegacy()
                .map_err(|e| format!("RFNOLEGACY: {e}"))
        }
        #[cfg(not(target_os = "r9"))]
        {
            Err("RFNOLEGACY: an r9 target's".into())
        }
    }

    fn spawn(&mut self, spec: &RexecCommand) -> Result<Box<dyn RexecChild>, String> {
        use std::process::{Command, Stdio};
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(&spec.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(all(unix, not(target_os = "r9")))]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn().map_err(|e| format!("exec rc: {e}"))?;
        let pid = child.id();
        Ok(Box::new(LiveChild { child, pid, exited: false }))
    }

    fn log(&mut self, line: &str) {
        if let Some(file) = &mut self.diagnostics {
            let _ = writeln!(file, "{line}");
        }
    }

    fn interrupt(&self) -> Option<InterruptHandle> {
        self.interrupt.clone()
    }
}

#[cfg(all(unix, not(target_os = "r9")))]
fn kill_process_group(pid: u32) {
    if pid == 0 {
        return;
    }
    use std::process::Command;
    let group = format!("-{pid}");
    for candidate in ["/bin/kill", "/usr/bin/kill"] {
        if std::path::Path::new(candidate).exists() {
            let _ = Command::new(candidate).arg("-KILL").arg("--").arg(&group).status();
            return;
        }
    }
    let _ = Command::new("kill").arg("-KILL").arg("--").arg(&group).status();
}

struct LiveChild {
    child: std::process::Child,
    pid: u32,
    exited: bool,
}

impl RexecChild for LiveChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.child.stdin.take().map(|s| Box::new(s) as Box<dyn Write + Send>)
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)
    }

    fn try_wait(&mut self) -> Result<Option<i32>, String> {
        let status = self.child.try_wait().map_err(|e| e.to_string())?;
        match status {
            Some(status) => {
                if !self.exited {
                    self.exited = true;
                    #[cfg(all(unix, not(target_os = "r9")))]
                    kill_process_group(self.pid);
                }
                Ok(Some(status.code().unwrap_or(1)))
            }
            None => Ok(None),
        }
    }

    fn kill(&mut self) {
        #[cfg(all(unix, not(target_os = "r9")))]
        kill_process_group(self.pid);
        #[cfg(target_os = "r9")]
        {
            let path = format!("/proc/{}/notepg", self.pid);
            let _ = std::fs::write(path, b"hangup");
        }
        let _ = self.child.kill();
    }
}

impl Drop for LiveChild {
    fn drop(&mut self) {
        if !self.exited {
            self.kill();
            let _ = self.child.try_wait();
        }
    }
}

struct ServerShared {
    closed: AtomicBool,
    failed: AtomicBool,
    suppressed: AtomicBool,
    terminal: AtomicBool,
    input_done: AtomicBool,
    child: Mutex<Option<Arc<Mutex<Box<dyn RexecChild>>>>>,
    shutdown: Option<InterruptHandle>,
}

impl ServerShared {
    fn new(shutdown: Option<InterruptHandle>) -> Self {
        Self {
            closed: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            suppressed: AtomicBool::new(false),
            terminal: AtomicBool::new(false),
            input_done: AtomicBool::new(false),
            child: Mutex::new(None),
            shutdown,
        }
    }

    fn input_done(&self) -> bool {
        self.input_done.load(Ordering::Acquire)
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    fn suppressed(&self) -> bool {
        self.suppressed.load(Ordering::Acquire)
    }

    fn set_child(&self, child: Arc<Mutex<Box<dyn RexecChild>>>) {
        if let Ok(mut slot) = self.child.lock() {
            *slot = Some(Arc::clone(&child));
        }
        if self.failed() || self.closed() {
            if let Ok(mut c) = child.lock() {
                c.kill();
            }
        }
    }

    fn kill_child(&self) {
        let child = self.child.lock().ok().and_then(|slot| slot.clone());
        if let Some(child) = child {
            if let Ok(mut c) = child.lock() {
                c.kill();
            }
        }
    }

    fn fail(&self) {
        let first = !self.failed.swap(true, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        self.suppressed.store(true, Ordering::SeqCst);
        if first {
            self.kill_child();
            if let Some(shutdown) = &self.shutdown {
                shutdown.interrupt();
            }
        }
    }
}

fn pump_input<R: Read + Send + 'static>(
    mut src: SealedReader<R>,
    mut child_stdin: Option<Box<dyn Write + Send>>,
    shared: Arc<ServerShared>,
) {
    let mut eof_seen = false;
    loop {
        if shared.failed() {
            break;
        }
        match wire::get(&mut src) {
            Ok(Some((wire::STDIN, data))) => {
                if eof_seen {
                    shared.fail();
                    break;
                }
                if let Some(stdin) = child_stdin.as_mut()
                    && !data.is_empty()
                    && stdin.write_all(&data).is_err()
                {
                    child_stdin = None;
                }
            }
            Ok(Some((wire::STDIN_EOF, data))) => {
                if eof_seen || !data.is_empty() {
                    shared.fail();
                    break;
                }
                eof_seen = true;
                child_stdin = None;
            }
            Ok(Some(_)) => {
                shared.fail();
                break;
            }
            Ok(None) => {
                if !eof_seen && !shared.terminal.load(Ordering::Acquire) {
                    shared.fail();
                }
                break;
            }
            Err(_) => {
                shared.fail();
                break;
            }
        }
    }
    shared.input_done.store(true, Ordering::Release);
}

fn pump_output<W: Write + Send + 'static>(
    mut src: Box<dyn Read + Send>,
    kind: u8,
    writer: Arc<Mutex<SealedWriter<W>>>,
    shared: Arc<ServerShared>,
) {
    let mut buf = vec![0u8; wire::MAX];
    loop {
        if shared.suppressed() {
            return;
        }
        let n = match src.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if shared.suppressed() {
            return;
        }
        let Ok(mut w) = writer.lock() else {
            shared.fail();
            return;
        };
        if shared.suppressed() {
            return;
        }
        if wire::put_one(&mut *w, kind, &buf[..n]).is_err() {
            drop(w);
            shared.fail();
            return;
        }
    }
}

fn reap_child(shared: &ServerShared, child: &Arc<Mutex<Box<dyn RexecChild>>>) {
    shared.kill_child();
    let deadline = Instant::now() + CHILD_REAP_GRACE;
    let mut last_kill = Instant::now();
    loop {
        match child.lock() {
            Ok(mut c) => match c.try_wait() {
                Ok(Some(_)) => return,
                Err(_) => return,
                Ok(None) => {}
            },
            Err(_) => return,
        }
        if Instant::now() >= deadline {
            break;
        }
        if last_kill.elapsed() >= Duration::from_millis(500) {
            shared.kill_child();
            last_kill = Instant::now();
        }
        thread::sleep(Duration::from_millis(5));
    }
    shared.kill_child();
    let _ = child.lock().map(|mut c| c.try_wait());
}

fn join_outputs(
    handles: Vec<JoinHandle<()>>,
    shared: &ServerShared,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let mut pending = Vec::new();
    for handle in handles {
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            pending.push(handle);
        }
    }
    if pending.is_empty() {
        return true;
    }
    shared.fail();
    let deadline = Instant::now() + Duration::from_millis(200);
    for handle in pending {
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
    false
}

fn join_input(handle: Option<JoinHandle<()>>, shutdown: Option<InterruptHandle>) {
    let Some(handle) = handle else { return };
    if handle.is_finished() {
        let _ = handle.join();
        return;
    }
    let first_grace = if shutdown.is_some() {
        Duration::from_millis(50)
    } else {
        Duration::from_millis(250)
    };
    let deadline = Instant::now() + first_grace;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    if !handle.is_finished()
        && let Some(shutdown) = &shutdown
    {
        shutdown.interrupt();
    }
    let second_grace = if shutdown.is_some() {
        Duration::from_secs(1)
    } else {
        Duration::from_millis(250)
    };
    let deadline = Instant::now() + second_grace;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

fn mark_handshake_complete_strict() -> Result<(), String> {
    match std::env::var(crate::remote::listen::HANDSHAKE_MARKER_ENV) {
        Err(std::env::VarError::NotPresent) => Ok(()),
        Ok(path) => {
            if path.is_empty()
                || !crate::remote::listen::mark_handshake_complete_at(&path)
            {
                Err("handshake marker write failed".into())
            } else {
                Ok(())
            }
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("handshake marker unavailable".into())
        }
    }
}

/// Serve one canonical rexec byte session with a ready protected profile.
#[allow(clippy::too_many_arguments)]
pub fn rexec_serve_profile_with_shutdown<R, W, F, O>(
    profile: &Profile,
    reader: R,
    writer: W,
    rpc: Rpc<F>,
    options: &Options,
    shutdown: Option<InterruptHandle>,
    os: &mut O,
) -> Result<i32, String>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
    O: RexecOs + ?Sized,
{
    let account = os.current_user()?;
    profile.preflight(&account)?;
    let mut io = SplitIo { r: reader, w: writer };
    let accepted = profile.accept_byte_session(&mut io, rpc, options, || os.current_user())?;
    let SplitIo { r, w } = io;

    let identity = accepted.identity().clone();
    if identity.service != Service::Rexec
        || identity.user != account
        || identity.mapped != Principal::User(profile.domain, profile.uid)
        || account != profile.user
    {
        return Err("rexec identity mismatch".into());
    }

    let shared = Arc::new(ServerShared::new(shutdown.clone()));
    let close: Hangup = {
        let shared = Arc::clone(&shared);
        Arc::new(move || shared.fail())
    };
    let session_guard = Arc::new(accepted.guard(close));
    let _idle_watch = session_guard.watch_every(IDLE_GUARD);
    let per_packet: Guard = {
        let session_guard = Arc::clone(&session_guard);
        let shared = Arc::clone(&shared);
        Arc::new(move || {
            if shared.closed() || shared.suppressed() {
                return Err("session closed".into());
            }
            session_guard.require()
        })
    };

    let sealed = SealedStream::new(
        Role::Server,
        &accepted.session_secret,
        &accepted.transcript,
        accepted.msize,
        r,
        w,
    )
    .guarded(per_packet);
    let (mut srd, swr) = sealed.split();
    let writer = Arc::new(Mutex::new(swr));

    let command = match wire::get(&mut srd) {
        Ok(Some((wire::CMD, body))) => {
            let command = match std::str::from_utf8(&body) {
                Ok(command) => command.to_string(),
                Err(_) => {
                    shared.fail();
                    return Err("invalid UTF-8 command".into());
                }
            };
            if command.is_empty() || command.trim().is_empty() || command.contains('\0') {
                shared.fail();
                return Err("invalid command".into());
            }
            command
        }
        Ok(Some(_)) => {
            shared.fail();
            return Err("expected a command record".into());
        }
        Ok(None) => {
            shared.fail();
            return Err("connection closed before the command".into());
        }
        Err(e) => {
            shared.fail();
            return Err(e.to_string());
        }
    };
    if let Err(e) = mark_handshake_complete_strict() {
        shared.fail();
        return Err(e);
    }

    session_guard.require()?;
    os.newns(&account)?;
    if os.current_user()? != account {
        return Err("service owner mismatch".into());
    }
    session_guard.require()?;
    os.nolegacy()?;
    session_guard.require()?;

    let home = format!("/usr/{account}");
    let spec = RexecCommand {
        program: "/bin/rc".into(),
        args: vec!["-lc".into(), command],
        env: vec![
            ("service".into(), "rx".into()),
            ("user".into(), account.clone()),
            ("home".into(), home.clone()),
        ],
        dir: home,
        user: account.clone(),
    };
    let mut child = os.spawn(&spec)?;
    let child_stdin = child.take_stdin();
    let child_stdout = child.take_stdout();
    let child_stderr = child.take_stderr();
    let child = Arc::new(Mutex::new(child));
    shared.set_child(Arc::clone(&child));
    if shared.failed() || session_guard.require().is_err() {
        reap_child(&shared, &child);
        return Err("session revoked before execution".into());
    }

    let input_handle = {
        let shared = Arc::clone(&shared);
        Some(thread::spawn(move || pump_input(srd, child_stdin, shared)))
    };
    let mut output_handles = Vec::new();
    if let Some(stdout) = child_stdout {
        let writer = Arc::clone(&writer);
        let shared = Arc::clone(&shared);
        output_handles.push(thread::spawn(move || {
            pump_output(stdout, wire::STDOUT, writer, shared)
        }));
    }
    if let Some(stderr) = child_stderr {
        let writer = Arc::clone(&writer);
        let shared = Arc::clone(&shared);
        output_handles.push(thread::spawn(move || {
            pump_output(stderr, wire::STDERR, writer, shared)
        }));
    }

    let mut status = None;
    loop {
        if shared.failed() {
            break;
        }
        let result = match child.lock() {
            Ok(mut c) => c.try_wait(),
            Err(_) => Err("child state unavailable".into()),
        };
        match result {
            Ok(Some(code)) => {
                status = Some(code);
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => {
                status = Some(1);
                break;
            }
        }
    }
    if shared.failed() {
        reap_child(&shared, &child);
        let _ = join_outputs(output_handles, &shared, OUTPUT_JOIN_GRACE);
        join_input(input_handle, shutdown);
        return Err("session aborted".into());
    }
    shared.terminal.store(true, Ordering::Release);
    let outputs_finished = join_outputs(output_handles, &shared, OUTPUT_JOIN_GRACE);
    if !outputs_finished || shared.failed() {
        shared.fail();
        reap_child(&shared, &child);
        join_input(input_handle, shutdown);
        return Err("session aborted".into());
    }
    let deadline = Instant::now() + Duration::from_millis(100);
    while !shared.input_done() && !shared.failed() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    if shared.failed() || session_guard.require().is_err() {
        shared.fail();
        reap_child(&shared, &child);
        join_input(input_handle, shutdown);
        return Err("session revoked".into());
    }
    let status = status.unwrap_or(1);
    let sent = {
        let mut w = writer.lock().map_err(|_| "output stream unavailable".to_string())?;
        if shared.failed() {
            Err("session revoked".into())
        } else {
            wire::put_one(&mut *w, wire::EXIT, &status.to_le_bytes())
                .and_then(|_| w.close_write())
                .map_err(|e| e.to_string())
        }
    };
    if let Err(e) = sent {
        shared.fail();
        reap_child(&shared, &child);
        join_input(input_handle, shutdown);
        return Err(format!("sending exit status: {e}"));
    }
    join_input(input_handle, shutdown);
    Ok(status)
}

/// Serve one canonical rexec byte session with a ready protected profile.
pub fn rexec_serve_profile<R, W, F, O>(
    profile: &Profile,
    reader: R,
    writer: W,
    rpc: Rpc<F>,
    options: &Options,
    os: &mut O,
) -> Result<i32, String>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
    O: RexecOs + ?Sized,
{
    rexec_serve_profile_with_shutdown(profile, reader, writer, rpc, options, None, os)
}

#[cfg(unix)]
pub fn rexec_serve_unix<F, O>(
    profile: &Profile,
    stream: &std::os::unix::net::UnixStream,
    rpc: Rpc<F>,
    options: &Options,
    os: &mut O,
) -> Result<i32, String>
where
    F: FnMut(&[u8]) -> Result<Vec<u8>, String>,
    O: RexecOs + ?Sized,
{
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    let interrupt = InterruptHandle::unix(stream);
    let options = options.clone().with_interrupt(interrupt.clone());
    rexec_serve_profile_with_shutdown(
        profile,
        reader,
        writer,
        rpc,
        &options,
        Some(interrupt),
        os,
    )
}

pub fn open_diagnostics_sink() -> Result<File, String> {
    let value = std::env::var(crate::remote::listen::CALL_STDERR_ENV).ok();
    let target = crate::remote::listen::call_stderr_from_value(value.as_deref());
    crate::remote::listen::open_call_stderr(&target).map_err(|e| e.to_string())
}

/// Serve one configured rexec call on fds 0/1.
pub fn rexec_serve_config<O: RexecOs + ?Sized>(
    config: &RexecConfig,
    options: &Options,
    os: &mut O,
) -> Result<i32, String> {
    let profile = config.profile()?;
    let account = os.current_user()?;
    profile.preflight(&account)?;
    let file = meshsession::factotum::FileRpc::open(&config.rpc)?;
    let rpc = meshsession::line_rpc(file, 4096).map_err(str::to_string)?;
    let (reader, writer) = r9_cmdlib::auth::live::call_pair()?;
    let shutdown = os.interrupt();
    let options = match &shutdown {
        Some(handle) => options.clone().with_interrupt(handle.clone()),
        None => options.clone(),
    };
    rexec_serve_profile_with_shutdown(
        &profile,
        reader,
        writer,
        rpc,
        &options,
        shutdown,
        os,
    )
}

/// `rexexec dom=<domain> service=rexec ...`
pub fn cmd_rexexec(args: &[String], _stderr: &mut dyn Write) -> i32 {
    let config = match parse_rexexec_config(args) {
        Ok(config) => config,
        Err(_) => return 2,
    };
    let sink = match open_diagnostics_sink() {
        Ok(sink) => sink,
        Err(_) => return 1,
    };
    let mut os = RcRunner::new(sink);
    let timeout = crate::remote::listen::handshake_timeout_from_env()
        .unwrap_or(crate::remote::listen::DEFAULT_HANDSHAKE_TIMEOUT);
    let options = Options::timeout(timeout);
    match rexec_serve_config(&config, &options, &mut os) {
        Ok(status) => status,
        Err(e) => {
            os.log(&format!("rexec: {e}"));
            1
        }
    }
}

#[cfg(test)]
mod tests;
