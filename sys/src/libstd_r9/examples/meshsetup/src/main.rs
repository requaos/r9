//! `meshsetup` CLI shell for the guided mesh provisioning core.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use domctl::invite::InviteSummary;
use domctl::qr_iso18004::QrMatrix;
use domctl::render_utf8::write_qr_utf8;
use meshsetup::{
    CPU_ACCESS_GROUP, CreateParams, DEFAULT_DOMAIN, DEFAULT_PORT, DEFAULT_UID, DEFAULT_USER,
    DEFAULT_USER_GROUPS, FileCtl, Invitation, InviteParams, JoinParams, LiveCpusrv, NicChoice,
    OsRandom, RootFs, activate, create_domain, detect_endpoint, invite_client, join_domain,
    now_unix, parse_offline_invite, read_public_key, show, validate_domain,
    validate_endpoint_address, verify,
};
use zeroize::{Zeroize, Zeroizing};

const USAGE: &str = "\
usage: meshsetup [--root <dir>] [subcommand]
  meshsetup [wizard] [--domain glenda.r9] [--user glenda] [--uid 1000] [--groups 0x3]
            [--address IPv4 | --nic etherN | --wireless | --wired] [--port 17010]
            [--password-file <path>] [--pubkey <64hex|path>] [--name <client>]
            [--show-qr|--qr|--uri] [--dark-bg] [--stage-only] [--no-start-cpusrv]
  meshsetup show     [--domain <domain>]
  meshsetup create   [same creation flags] [--stage-only] [--no-start-cpusrv]
  meshsetup invite   [--domain <domain>] [--pubkey <64hex|path>] [--name <client>]
                     [--user <user>] [--uid <u32>] [--groups <mask>]
                     [--show-qr|--qr|--uri] [--dark-bg]
  meshsetup verify   [--domain <domain>]
  meshsetup activate [--domain <domain>] [--no-start-cpusrv]
  meshsetup join     --domain <d> --ca-pub <64hex> --ca-kid <u16> --psk-file <path>
                     --crl <path> --users <path> --users-sig <path>
                     --server-key <path> --server-cert <path> [--server-sign-key <path>]
                     [--client-key <path>] [--client-cert <path>] [--user <name>]
                     [--password-file <path>] [--invite-file <path>] [--sas <digits>]
                     [--required-groups <mask>] [--address IPv4|--nic <name>] [--port <u16>]
                     [--stage-only] [--no-start-cpusrv]

Secrets (passwords, keys, PSK) are read from stdin or files, never arguments.
";

struct Opts {
    values: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}

impl Opts {
    fn parse(raw: &[String]) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        let mut flags = BTreeSet::new();
        let mut i = 0;
        while i < raw.len() {
            let arg = &raw[i];
            if let Some(body) = arg.strip_prefix("--") {
                if let Some((key, value)) = body.split_once('=') {
                    values.insert(norm_key(key), value.to_string());
                } else if i + 1 < raw.len() && !raw[i + 1].starts_with("--") {
                    values.insert(norm_key(body), raw[i + 1].clone());
                    i += 1;
                } else {
                    flags.insert(norm_key(body));
                }
            } else if arg == "-h" {
                flags.insert("help".to_string());
            } else {
                return Err(format!("unexpected argument {arg:?}"));
            }
            i += 1;
        }
        Ok(Self { values, flags })
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }
}

fn norm_key(key: &str) -> String {
    key.replace('-', "_")
}

fn parse_hex32(text: &str) -> Result<[u8; 32], String> {
    let text = text.trim();
    if text.len() != 64 {
        return Err("expected 64 hex digits".to_string());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = u8::from_str_radix(&text[2 * i..2 * i + 1], 16)
            .map_err(|_| "invalid hex".to_string())?;
        let lo = u8::from_str_radix(&text[2 * i + 1..2 * i + 2], 16)
            .map_err(|_| "invalid hex".to_string())?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn read_secret_key(path: &str) -> Result<Zeroizing<[u8; 32]>, String> {
    let text = Zeroizing::new(fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?);
    let parsed = parse_hex32(&text).map_err(|e| format!("{path}: {e}"))?;
    if parsed.iter().all(|&b| b == 0) {
        return Err(format!("{path}: zero key material"));
    }
    Ok(Zeroizing::new(parsed))
}

fn read_secret_psk(path: &str) -> Result<[u8; 32], String> {
    let key = read_secret_key(path)?;
    Ok(*key)
}

fn read_cert(path: &str) -> Result<crypto::cert::MeshCert, String> {
    let raw = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    domctl::decode_cert_file(&raw).map_err(|e| format!("{path}: {e}"))
}

fn parse_u16(value: Option<&str>, name: &str, default: u16) -> Result<u16, String> {
    match value {
        None => Ok(default),
        Some(text) => text.parse::<u16>().map_err(|_| format!("{name}: not a u16")),
    }
}

fn parse_u32(value: Option<&str>, name: &str, default: u32) -> Result<u32, String> {
    match value {
        None => Ok(default),
        Some(text) => text.parse::<u32>().map_err(|_| format!("{name}: not a u32")),
    }
}

fn parse_groups(value: Option<&str>, default: u64) -> Result<u64, String> {
    let Some(text) = value else { return Ok(default) };
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| "groups: not a mask".to_string()),
        None => text.parse::<u64>().map_err(|_| "groups: not a mask".to_string()),
    }
}

fn read_line(prompt: Option<&str>) -> Result<String, String> {
    if let Some(prompt) = prompt {
        eprint!("{prompt}");
        let _ = io::stderr().flush();
    }
    let mut line = String::new();
    let n = io::stdin().read_line(&mut line).map_err(|e| format!("stdin: {e}"))?;
    if n == 0 {
        return Err("unexpected end of input".to_string());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

struct ConsIo {
    cons: Option<fs::File>,
    ctl: Option<fs::File>,
}

impl ConsIo {
    fn open() -> Self {
        let cons = fs::File::open("/dev/cons").ok();
        Self { cons, ctl: None }
    }
}

impl factotum::getkey::Cons for ConsIo {
    fn write(&mut self, text: &str) {
        if let Some(cons) = &mut self.cons {
            let _ = cons.write_all(text.as_bytes());
        } else {
            eprint!("{text}");
            let _ = io::stderr().flush();
        }
    }

    fn read_byte(&mut self) -> Option<u8> {
        let mut byte = [0u8; 1];
        if let Some(cons) = &mut self.cons {
            cons.read_exact(&mut byte).ok().map(|_| byte[0])
        } else {
            io::stdin().read_exact(&mut byte).ok().map(|_| byte[0])
        }
    }

    fn set_raw(&mut self, raw: bool) {
        if raw {
            if let Ok(mut ctl) = fs::OpenOptions::new().write(true).open("/dev/consctl") {
                let _ = ctl.write_all(b"rawon");
                self.ctl = Some(ctl);
            }
        } else if let Some(mut ctl) = self.ctl.take() {
            let _ = ctl.write_all(b"rawoff");
        }
    }
}

fn read_password(opts: &Opts, user: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = opts.value("password_file") {
        let mut bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        while matches!(bytes.last(), Some(b'\n' | b'\r')) {
            bytes.pop();
        }
        if bytes.is_empty() {
            return Err(format!("{path}: empty password"));
        }
        return Ok(bytes);
    }
    if !io::stdin().is_terminal() {
        let first = read_line(None)?;
        if first.is_empty() {
            return Err("password must not be empty".to_string());
        }
        return Ok(first.into_bytes());
    }
    let mut cons = ConsIo::open();
    let Some(mut first) =
        factotum::getkey::readcons(&mut cons, &format!("password for {user}"), None, true)
    else {
        return Err("password input cancelled".to_string());
    };
    if first.is_empty() {
        first.zeroize();
        return Err("password must not be empty".to_string());
    }
    let Some(mut second) = factotum::getkey::readcons(&mut cons, "repeat password", None, true)
    else {
        first.zeroize();
        return Err("password input cancelled".to_string());
    };
    if first != second {
        first.zeroize();
        second.zeroize();
        return Err("passwords do not match".to_string());
    }
    let bytes = first.as_bytes().to_vec();
    first.zeroize();
    second.zeroize();
    Ok(bytes)
}

fn parse_choice(opts: &Opts) -> Result<NicChoice, String> {
    if let Some(nic) = opts.value("nic") {
        return Ok(NicChoice::Named(nic.to_string()));
    }
    if opts.flag("wireless") && opts.flag("wired") {
        return Err("choose one of --wireless or --wired".to_string());
    }
    if opts.flag("wireless") {
        return Ok(NicChoice::Wireless);
    }
    if opts.flag("wired") {
        return Ok(NicChoice::Wired);
    }
    Ok(NicChoice::Auto)
}

fn resolve_endpoint(opts: &Opts, port: u16) -> Result<(String, Option<String>), String> {
    if let Some(address) = opts.value("address").or_else(|| opts.value("endpoint")) {
        let address = validate_endpoint_address(address)?;
        let nic = opts.value("nic").map(str::to_string);
        return Ok((address, nic));
    }
    let choice = parse_choice(opts)?;
    let fs = RootFs::new("/");
    let endpoint = detect_endpoint(&fs, &choice, None, port)?;
    Ok((endpoint.address, endpoint.nic))
}

fn state_exists(root: &Path, domain: &str) -> bool {
    root.join("adm/mesh").join(domain).join("state").exists()
}

fn print_activate(report: &meshsetup::ActivateReport) {
    println!("{}", report.render());
}

fn print_invite_summary(inv: &Invitation) {
    println!(
        "domain={} client={} user={} uid={} groups=0x{:016x} serial={} node={} cert={} reused={}",
        inv.domain,
        inv.client_name,
        inv.user,
        inv.uid,
        inv.groups_mask,
        inv.serial,
        inv.node_id,
        inv.cert_path,
        inv.reused
    );
}

fn display_invitation(inv: &Invitation, opts: &Opts) -> Result<(), String> {
    let show_uri = opts.flag("uri");
    let show_qr = opts.flag("show_qr") || opts.flag("qr");
    if !show_uri && !show_qr {
        return Ok(());
    }
    eprintln!(
        "WARNING: the enrollment QR/URI contains the domain PSK; keep it secret and share it only with the intended client."
    );
    let sas_hi = inv.sas_digits / 1000;
    let sas_lo = inv.sas_digits % 1000;
    println!("{}", inv.qr_uri);
    println!("SAS: {sas_hi:03}-{sas_lo:03}");
    if show_qr {
        let qr = QrMatrix::encode_bytes_ecc_m(inv.qr_uri.as_bytes())?;
        let summary = InviteSummary {
            qr_uri: inv.qr_uri.clone(),
            domain: inv.domain.clone(),
            label_user: inv.user.clone(),
            sas_digits: inv.sas_digits,
            ttl_secs: None,
            groups_mask: inv.groups_mask,
            ticket_path: None,
        };
        let dark = opts.flag("dark_bg");
        let mut out = io::stdout().lock();
        write_qr_utf8(&mut out, &qr, &summary, dark).map_err(|e| format!("write QR: {e}"))?;
    }
    Ok(())
}

fn invite_from_opts(root: &Path, opts: &Opts, prompt_pubkey: bool) -> Result<Invitation, String> {
    let pubkey = match opts.value("pubkey") {
        Some(value) => read_public_key(value)?,
        None if prompt_pubkey => loop {
            let line = read_line(Some("client public key (64 hex): "))?;
            if line.is_empty() {
                return Err("client public key is required".to_string());
            }
            match read_public_key(&line) {
                Ok(key) => break key,
                Err(error) => eprintln!("meshsetup: {error}"),
            }
        },
        None => return Err("missing --pubkey <64hex|path>".to_string()),
    };
    let client_name = opts.value("name").unwrap_or(DEFAULT_USER).to_string();
    let user = opts.value("user").map(str::to_string);
    let uid = match opts.value("uid") {
        Some(value) => Some(parse_u32(Some(value), "uid", 0)?),
        None => None,
    };
    let groups = match opts.value("groups") {
        Some(value) => Some(parse_groups(Some(value), 0)?),
        None => None,
    };
    let params = InviteParams { client_name, public_key: pubkey, user, uid, groups };
    invite_client(root, opts.value("domain"), &params, now_unix())
}

fn cmd_show(root: &Path, opts: &Opts) -> Result<(), String> {
    let report = show(root, opts.value("domain"))?;
    print!("{}", report.render());
    Ok(())
}

fn cmd_create(root: &Path, opts: &Opts, wizard: bool) -> Result<(), String> {
    let domain = opts.value("domain").unwrap_or(DEFAULT_DOMAIN).to_string();
    validate_domain(&domain)?;
    let user = opts.value("user").unwrap_or(DEFAULT_USER).to_string();
    let uid = parse_u32(opts.value("uid"), "uid", DEFAULT_UID)?;
    let groups = parse_groups(opts.value("groups"), DEFAULT_USER_GROUPS)?;
    let port = parse_u16(opts.value("port"), "port", DEFAULT_PORT)?;
    let (endpoint, nic) = resolve_endpoint(opts, port)?;
    let existing = state_exists(root, &domain);
    let password = if existing && opts.value("password_file").is_none() {
        Vec::new()
    } else if existing && !root.join("usr").join(&user).join("lib/mesh.vault").exists() {
        read_password(opts, &user)?
    } else if existing {
        opts.value("password_file")
            .map(|_| read_password(opts, &user))
            .transpose()?
            .unwrap_or_default()
    } else {
        read_password(opts, &user)?
    };
    let params = CreateParams {
        domain: domain.clone(),
        endpoint,
        port,
        nic,
        first_user: user,
        first_uid: uid,
        first_groups: groups,
        first_password: password,
        kid: 1,
        epoch: 1,
    };
    let mut random = OsRandom;
    let report = create_domain(root, &params, &mut random, now_unix())?;
    println!(
        "domain={} kind={} endpoint={} port={} server-node={} server-public-key={} ca-public-key={} first-user={} uid={} created={}",
        report.domain,
        report.kind.as_str(),
        report.endpoint,
        report.port,
        report.server_node,
        report.server_public_key,
        report.ca_pub,
        report.first_user,
        report.first_uid,
        report.created
    );
    if !opts.flag("stage_only") {
        let mut ctl = FileCtl::at_root(root);
        let mut cpusrv = LiveCpusrv::new();
        let report =
            activate(root, Some(&domain), &mut ctl, &mut cpusrv, !opts.flag("no_start_cpusrv"))?;
        print_activate(&report);
    }
    if wizard {
        let want_invite = opts.value("pubkey").is_some()
            || (io::stdin().is_terminal() && !opts.flag("non_interactive"));
        if want_invite {
            let prompt = opts.value("pubkey").is_none();
            let inv = invite_from_opts(root, opts, prompt)?;
            print_invite_summary(&inv);
            if opts.flag("show_qr") || opts.flag("qr") || opts.flag("uri") {
                display_invitation(&inv, opts)?;
            } else if io::stdin().is_terminal() && !opts.flag("non_interactive") {
                let answer = read_line(Some("Display sensitive QR/URI now? [y/N]: "))?;
                if matches!(answer.as_str(), "y" | "Y" | "yes" | "YES") {
                    let mut show = Opts { values: opts.values.clone(), flags: opts.flags.clone() };
                    show.flags.insert("show_qr".to_string());
                    display_invitation(&inv, &show)?;
                }
            }
        }
        println!(
            "next-step: on the client run `r9term-desktop enroll --name <name>`, give its public key to `meshsetup invite`, then import the r9enroll URI"
        );
    }
    Ok(())
}

fn cmd_invite(root: &Path, opts: &Opts) -> Result<(), String> {
    let interactive = io::stdin().is_terminal();
    let inv = invite_from_opts(root, opts, true)?;
    print_invite_summary(&inv);
    if opts.flag("show_qr") || opts.flag("qr") || opts.flag("uri") {
        display_invitation(&inv, opts)?;
    } else if interactive {
        let answer = read_line(Some("Display sensitive QR/URI now? [y/N]: "))?;
        if matches!(answer.as_str(), "y" | "Y" | "yes" | "YES") {
            let mut show = Opts { values: opts.values.clone(), flags: opts.flags.clone() };
            show.flags.insert("show_qr".to_string());
            display_invitation(&inv, &show)?;
        }
    }
    Ok(())
}

fn cmd_verify(root: &Path, opts: &Opts) -> Result<bool, String> {
    let mut ctl = FileCtl::at_root(root);
    let mut cpusrv = LiveCpusrv::new();
    let report = verify(root, opts.value("domain"), &mut ctl, &mut cpusrv)?;
    print!("{}", report.render());
    Ok(report.ok())
}

fn cmd_activate(root: &Path, opts: &Opts) -> Result<(), String> {
    let mut ctl = FileCtl::at_root(root);
    let mut cpusrv = LiveCpusrv::new();
    let report =
        activate(root, opts.value("domain"), &mut ctl, &mut cpusrv, !opts.flag("no_start_cpusrv"))?;
    print_activate(&report);
    Ok(())
}

fn parse_sas(value: Option<&str>) -> Result<Option<u32>, String> {
    let Some(text) = value else { return Ok(None) };
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 6 {
        return Err("--sas must be six digits".to_string());
    }
    let value = digits.parse::<u32>().map_err(|_| "--sas: not a number".to_string())?;
    Ok(Some(value))
}

fn cmd_join(root: &Path, opts: &Opts) -> Result<(), String> {
    let invite_uri = match opts.value("invite_file") {
        Some(path) => Some(fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?),
        None => None,
    };
    let material = invite_uri.as_deref().map(parse_offline_invite).transpose()?;
    let domain = match opts.value("domain") {
        Some(value) => value.to_string(),
        None => material.as_ref().map(|m| m.domain.clone()).ok_or("join: missing --domain")?,
    };
    validate_domain(&domain)?;
    let ca_pub = match opts.value("ca_pub") {
        Some(value) => read_public_key(value)?,
        None => material.as_ref().map(|m| m.ca_pub).ok_or("join: missing --ca-pub")?,
    };
    let ca_kid = match opts.value("ca_kid") {
        Some(value) => value.parse::<u16>().map_err(|_| "join: bad --ca-kid".to_string())?,
        None => material.as_ref().map(|m| m.ca_kid).ok_or("join: missing --ca-kid")?,
    };
    let psk = match opts.value("psk_file") {
        Some(path) => read_secret_psk(path)?,
        None => material
            .as_ref()
            .and_then(|m| m.psk)
            .ok_or("join: missing --psk-file and invite has no PSK")?,
    };
    let crl_path = opts.value("crl").ok_or("join: missing --crl")?;
    let crl = fs::read(crl_path).map_err(|e| format!("{crl_path}: {e}"))?;
    let users_path = opts.value("users").ok_or("join: missing --users")?;
    let users = fs::read(users_path).map_err(|e| format!("{users_path}: {e}"))?;
    let sig_path = opts.value("users_sig").ok_or("join: missing --users-sig")?;
    let users_sig = fs::read(sig_path).map_err(|e| format!("{sig_path}: {e}"))?;
    let server_key = opts.value("server_key").ok_or("join: missing --server-key")?;
    let server_x25519 = read_secret_psk(server_key)?;
    let server_ed25519 = opts.value("server_sign_key").map(read_secret_psk).transpose()?;
    let server_cert_path = opts.value("server_cert").ok_or("join: missing --server-cert")?;
    let server_cert = read_cert(server_cert_path)?;
    let client_cert = opts.value("client_cert").map(read_cert).transpose()?;
    let client_x25519 = opts.value("client_key").map(read_secret_psk).transpose()?;
    let port = parse_u16(opts.value("port"), "port", DEFAULT_PORT)?;
    let (endpoint, nic) = resolve_endpoint(opts, port)?;
    let required_groups = parse_groups(
        opts.value("required_groups"),
        if invite_uri.is_some() { CPU_ACCESS_GROUP } else { 0 },
    )?;
    let expected_sas = parse_sas(opts.value("sas"))?;
    let first_user = opts.value("user").or_else(|| opts.value("client_user")).map(str::to_string);
    let password = if client_x25519.is_some() {
        read_password(opts, first_user.as_deref().unwrap_or(DEFAULT_USER))?
    } else {
        Vec::new()
    };
    let params = JoinParams {
        domain: domain.clone(),
        ca_kid,
        ca_pub,
        psk,
        crl,
        users,
        users_sig,
        server_x25519,
        server_ed25519,
        server_cert,
        client_cert,
        client_x25519,
        endpoint,
        port,
        nic,
        offline_uri: invite_uri,
        expected_sas,
        required_groups,
        first_user,
        first_password: password,
    };
    let mut random = OsRandom;
    let report = join_domain(root, &params, &mut random, now_unix())?;
    println!(
        "domain={} ca-public-key={} server-node={} server-public-key={} client-node={} user={} uid={} groups=0x{:016x} sas={} users-seq={} crl-seq={} vault={}",
        report.domain,
        report.ca_pub,
        report.server_node,
        report.server_public_key,
        report.client_node.as_deref().unwrap_or("-"),
        report.client_user,
        report.client_uid,
        report.groups_mask,
        report
            .sas_digits
            .map(|sas| format!("{:03}-{:03}", sas / 1000, sas % 1000))
            .unwrap_or_else(|| "-".to_string()),
        report.users_seq,
        report.crl_seq,
        report.first_vault,
    );
    if !opts.flag("stage_only") {
        let mut ctl = FileCtl::at_root(root);
        let mut cpusrv = LiveCpusrv::new();
        let report =
            activate(root, Some(&domain), &mut ctl, &mut cpusrv, !opts.flag("no_start_cpusrv"))?;
        print_activate(&report);
    }
    Ok(())
}

fn run() -> Result<bool, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().is_some_and(|arg| arg == "--help" || arg == "-h" || arg == "help") {
        print!("{USAGE}");
        return Ok(true);
    }
    let (sub, rest): (String, &[String]) = match raw.first() {
        None => ("wizard".to_string(), &[]),
        Some(first) if first.starts_with('-') => ("wizard".to_string(), &raw[..]),
        Some(first) => (first.clone(), &raw[1..]),
    };
    let opts = Opts::parse(rest)?;
    if opts.flag("help") {
        print!("{USAGE}");
        return Ok(true);
    }
    let root = PathBuf::from(opts.value("root").unwrap_or("/"));
    match sub.as_str() {
        "wizard" => {
            cmd_create(&root, &opts, true)?;
            Ok(true)
        }
        "create" => {
            cmd_create(&root, &opts, false)?;
            Ok(true)
        }
        "show" => {
            cmd_show(&root, &opts)?;
            Ok(true)
        }
        "invite" => {
            cmd_invite(&root, &opts)?;
            Ok(true)
        }
        "verify" => cmd_verify(&root, &opts),
        "activate" => {
            cmd_activate(&root, &opts)?;
            Ok(true)
        }
        "join" => {
            cmd_join(&root, &opts)?;
            Ok(true)
        }
        other => Err(format!("unknown subcommand {other:?}\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("meshsetup: {error}");
            ExitCode::from(1)
        }
    }
}
