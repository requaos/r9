//! `auth/enroll`: the shell around the [`enroll`] core.
//!
//! ```text
//! auth/enroll [-fn] [-r node|user] [-u name] [-c crl] [-e enroll] [-v vault]
//!             [-E epoch] [-m mtpt] invite
//! auth/enroll -k [-f] [-m mtpt] dom              # offline: make the key, print it
//! auth/enroll -p [-m mtpt] [-s pop] dom notifykey  # gateway: one call on fd 0
//! ```

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;

use enroll::{Claim, CrlSource, FileClaim, NinepClaim, Options, Role, VaultTarget, tcp_addr};
use r9term_proto::enrollment::{EnrollmentQr, QrKind};
use factotum::getkey::{Cons, readcons};
use factotum::login::FileFactotum;

fn usage() -> ! {
    eprintln!(
        "usage: auth/enroll [-fn] [-r node|user] [-u name] [-c crl] [-e enroll] [-v vault] [-E epoch] [-m mtpt] invite\n\
         \x20      auth/enroll -k [-f] [-m mtpt] dom\n\
         \x20      auth/enroll -p [-m mtpt] [-s pop] dom notifykey\n\
         \x20      auth/enroll stage TRUST CRL PENDING_PUB_HEX SCAN_FILE BUNDLE NEW_DIR"
    );
    std::process::exit(1)
}

struct Flags {
    bools: Vec<char>,
    vals: Vec<(char, String)>,
    args: Vec<String>,
}

impl Flags {
    fn parse(argv: &[String]) -> Flags {
        let mut f = Flags { bools: Vec::new(), vals: Vec::new(), args: Vec::new() };
        let mut i = 0;
        while i < argv.len() {
            let a = &argv[i];
            if a == "--" {
                f.args.extend(argv[i + 1..].iter().cloned());
                break;
            }
            let Some(letters) = a.strip_prefix('-').filter(|l| !l.is_empty()) else {
                f.args.extend(argv[i..].iter().cloned());
                break;
            };
            for (n, c) in letters.char_indices() {
                if "rucevEms".contains(c) {
                    let rest = &letters[n + c.len_utf8()..];
                    let v = if rest.is_empty() {
                        i += 1;
                        argv.get(i).cloned().unwrap_or_else(|| usage())
                    } else {
                        rest.to_string()
                    };
                    f.vals.push((c, v));
                    break;
                } else if "fnkp".contains(c) {
                    f.bools.push(c);
                } else {
                    usage();
                }
            }
            i += 1;
        }
        f
    }

    fn has(&self, c: char) -> bool {
        self.bools.contains(&c)
    }

    fn val(&self, c: char) -> Option<&str> {
        self.vals.iter().rev().find(|(k, _)| *k == c).map(|(_, v)| v.as_str())
    }
}

struct R9Cons {
    cons: File,
    ctl: Option<File>,
}

impl Cons for R9Cons {
    fn write(&mut self, text: &str) {
        let _ = self.cons.write_all(text.as_bytes());
    }
    fn read_byte(&mut self) -> Option<u8> {
        let mut b = [0u8; 1];
        match self.cons.read(&mut b) {
            Ok(1) => Some(b[0]),
            _ => None,
        }
    }
    fn set_raw(&mut self, raw: bool) {
        if let Some(ctl) = self.ctl.as_mut() {
            let _ = ctl.write_all(if raw { b"rawon" } else { b"rawoff" });
        }
    }
}

fn passphrase(path: &str) -> Result<String, String> {
    let cons = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/cons")
        .map_err(|e| format!("/dev/cons: {e}"))?;
    let ctl = OpenOptions::new().write(true).open("/dev/consctl").ok();
    let mut c = R9Cons { cons, ctl };
    let first =
        readcons(&mut c, &format!("passphrase for {path}"), None, true).ok_or("no passphrase")?;
    let again = readcons(&mut c, "again", None, true).ok_or("no passphrase")?;
    if first != again {
        return Err("the passphrases differ".into());
    }
    if first.is_empty() {
        return Err("an empty passphrase seals nothing".into());
    }
    Ok(first)
}

fn read_text_or(arg: &str) -> String {
    std::fs::read_to_string(arg).map(|s| s.trim().to_string()).unwrap_or_else(|_| arg.to_string())
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    if s.len() != 64 {
        return Err("notifykey: want 64 hex digits".into());
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| "notifykey: not hex")?;
    }
    Ok(out)
}

fn user() -> String {
    std::fs::read_to_string("/dev/user").map(|s| s.trim().to_string()).unwrap_or_default()
}

fn claimer(endpoint: &str) -> Result<Box<dyn Claim>, String> {
    if endpoint.starts_with('/') {
        return Ok(Box::new(FileClaim(endpoint.to_string())));
    }
    let addr = tcp_addr(endpoint).ok_or_else(|| {
        format!("claim endpoint {endpoint}: want tcp!host!port or a mounted /mnt/enroll (-e)")
    })?;
    let s = TcpStream::connect(&addr).map_err(|e| format!("{endpoint}: {e}"))?;
    Ok(Box::new(NinepClaim(Some(s))))
}

fn crl_source(path: String) -> Result<CrlSource, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let published_unix = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(CrlSource { bytes, published_unix, path: Some(path) })
}

fn run_enroll(f: &Flags, io: &mut FileFactotum) -> Result<(), String> {
    let [invite] = f.args.as_slice() else { usage() };
    let uri = read_text_or(invite);
    let parsed = EnrollmentQr::from_uri(&uri).map_err(|e| format!("invite refused: {e:?}"))?;
    let dom = parsed.domain().to_string();
    let role = Role::parse(f.val('r').unwrap_or("node"))?;
    let name = f.val('u').map(str::to_string);
    let crl_path = f.val('c').map(str::to_string).or_else(|| {
        let p = format!("/n/dom/{dom}/revoked.roar");
        std::path::Path::new(&p).exists().then_some(p)
    });
    let crl = crl_path.map(crl_source).transpose()?;
    let vault = if f.has('n') {
        None
    } else {
        let path = match (f.val('v'), role) {
            (Some(v), _) => v.to_string(),
            (None, Role::Node) => format!("/adm/keys/{dom}.vault"),
            (None, Role::User) => {
                format!("/usr/{}/lib/mesh.vault", name.clone().unwrap_or_else(user))
            }
        };
        let passphrase = passphrase(&path)?;
        Some(VaultTarget { path, passphrase })
    };
    let epoch = match f.val('E') {
        Some(e) => Some(e.parse::<u16>().map_err(|_| "-E: not a u16")?),
        None => None,
    };
    let opts = Options { role, name, force: f.has('f'), crl, epoch, vault };
    let online_endpoint = match parsed.kind() {
        QrKind::OnlineTicket { enroll_endpoint, .. } => Some(enroll_endpoint.clone()),
        QrKind::OfflineFile { .. } => None,
    };
    let endpoint = match (online_endpoint.as_deref(), f.val('e')) {
        (_, Some(e)) => e.to_string(),
        (Some(e), None) if e.starts_with('/') || tcp_addr(e).is_some() => e.to_string(),
        _ => "/mnt/enroll".to_string(),
    };
    let online = matches!(parsed.kind(), QrKind::OnlineTicket { .. });
    let mut claim: Box<dyn Claim> =
        if online { claimer(&endpoint)? } else { Box::new(FileClaim(endpoint)) };
    let dial = |d: &str| -> Result<TcpStream, String> {
        let addr = tcp_addr(d).ok_or_else(|| format!("want tcp!host!port, not {d}"))?;
        TcpStream::connect(&addr).map_err(|e| e.to_string())
    };
    let report = enroll::enroll(io, &uri, &opts, &mut claim, dial)?;
    let hexpub: String = report.public.iter().map(|b| format!("{b:02x}")).collect();
    println!(
        "enrolled {} in {}: uid {} serial {} key {hexpub}",
        if report.role == Role::User { "user" } else { "node" },
        report.dom,
        report.principal_uid,
        report.serial
    );
    if report.proved {
        println!("proof of possession accepted by the gateway");
    }
    match &report.vault {
        Some(v) => println!("sealed in {v}"),
        None => println!("not sealed (-n): the identity lives only in this factotum"),
    }
    if let Some(req) = &report.directory_request {
        println!("for login, the domain authority must list this user:\n{req}");
    }
    Ok(())
}

struct Stdio(io::Stdin, io::Stdout);

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush()
    }
}

struct Conv<'a>(&'a mut FileFactotum, usize);

impl meshsession::RpcLine for Conv<'_> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        factotum::login::FactotumIo::rpc(self.0, self.1, line)
    }
}

fn run_pop(f: &Flags, io: &mut FileFactotum) -> Result<(), String> {
    let [dom, key] = f.args.as_slice() else { usage() };
    let notify = hex32(&read_text_or(key))?;
    let sink = f.val('s').unwrap_or("/mnt/enroll/pop");
    let conv = factotum::login::FactotumIo::rpc_open(io)?;
    let mut stream = Stdio(io::stdin(), io::stdout());
    let proved = match tcp_addr(sink) {
        Some(addr) => {
            let s = TcpStream::connect(&addr).map_err(|e| format!("{sink}: {e}"))?;
            enroll::pop::serve(
                &mut stream,
                Conv(io, conv),
                dom,
                &notify,
                &mut enroll::pop::NinepPop(Some(s)),
            )
        }
        None => enroll::pop::serve(
            &mut stream,
            Conv(io, conv),
            dom,
            &notify,
            &mut enroll::pop::FilePop(sink.to_string()),
        ),
    }?;
    eprintln!(
        "enroll: proof of possession for serial {} uid {}",
        proved.serial, proved.principal_uid
    );
    Ok(())
}

fn stage(args: &[String]) -> io::Result<()> {
    use r9_enroll::{OfflineFile, Snapshot, hex32, stage as stage_enrollment};
    use r9term_proto::enrollment::MAX_URI_LEN;

    let [record, crl, public, scan, bundle, dir] = args else { usage() };
    let pending = hex32(public)?;
    let mut uri = String::new();
    File::open(scan)?.take(MAX_URI_LEN as u64 + 2).read_to_string(&mut uri)?;
    let picked = OfflineFile::read(uri.strip_suffix('\n').unwrap_or(&uri), File::open(bundle)?)?;
    eprintln!("Enter the six digits from the trusted issuer display (empty cancels):");
    let mut digits = String::new();
    io::stdin().lock().take(8).read_line(&mut digits)?;
    let sas = digits.strip_suffix('\n').unwrap_or(&digits);
    if sas.is_empty() {
        return Err(io::Error::other("cancelled"));
    }
    let snapshot = Snapshot::read(File::open(record)?, File::open(crl)?)?;
    picked.with_verified(&snapshot, &pending, sas, |qr, verified| {
        let staged = stage_enrollment(verified, dir.as_ref())?;
        writeln!(
            io::stdout().lock(),
            "staged domain={} uid={} issuer={} serial={} epoch={} user={} gateway={} dial={}",
            qr.domain(),
            staged.uid,
            staged.reference.issuer_id,
            staged.reference.serial,
            staged.epoch,
            staged.user_digest,
            staged.gateway_digest,
            qr.gateway(),
        )
    })
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().is_some_and(|sub| sub == "stage") {
        if let Err(err) = stage(&argv[1..]) {
            eprintln!("auth/enroll stage: {err}");
            std::process::exit(1);
        }
        return;
    }
    let f = Flags::parse(&argv);
    let mut io = FileFactotum::new(f.val('m').unwrap_or("/mnt"));
    let result = if f.has('k') {
        let [dom] = f.args.as_slice() else { usage() };
        enroll::keygen(&mut io, dom, f.has('f')).map(|public| {
            let hexpub: String = public.iter().map(|b| format!("{b:02x}")).collect();
            println!("{hexpub}");
        })
    } else if f.has('p') {
        run_pop(&f, &mut io)
    } else {
        run_enroll(&f, &mut io)
    };
    if let Err(e) = result {
        eprintln!("auth/enroll: {e}");
        std::process::exit(1);
    }
}
