//! `domctl` — the thin `libstd_r9` shell for the Domain Authority CLI.
//!
//! The pure core lives in `lib.rs`; this shell only parses arguments, reads
//! the host/r9 files and prints the `ctl` lines.  `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Read;
use std::path::Path;

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MeshCert, authority_binding_id,
    encode_delegated_auth_record,
};
use domctl::invite::{self, OfflineBundleParams, TicketParams};
use domctl::qr_iso18004::QrMatrix;
use domctl::{
    arg, arg_u16, arg_u32, crl_epoch, gen_node, hex_encode, hex32, init_ca, inspect_cert,
    inspect_crl, issue_cert, next_crl_seq, node_ctl_line, pack_crl_at, parse_list, parse_number,
    role_mask, users_add, users_default_path, users_list, users_rm, users_sig_path, users_sign,
    write_atomic,
};
use crypto::userdir::RowId;
use domctl::{render_draw, render_utf8};

fn usage() {
    eprintln!(
        "usage:
  domctl init-ca    dom=<name> kid=<u16> [epoch=<u16>] out=<dir> ca_key=<path>
  domctl gen-node   out=<keyfile>
  domctl sign-pub   priv_file=<keyfile>
  domctl issue-cert dom=<name> ca_key=<path> kid=<u16> pub=<64hex> serial=<u32>
                    [uid=<u32>] [groups=<0x...|dec>] [from=<u16>] [expires=<u16>]
                    [role=node,user,authority] [sign_pub=<64hex>] [out_dir=<peers_dir>]
                    [priv_file=<path>] [auth_out=<184-byte record path>]
  domctl pack-crl   dom=<name> ca_key=<path> kid=<u16> [seq=<u64>] [min_epoch=<u16>]
                    [epoch=<u16>] [serials=1,2,...] [uids=10,20,...] out=<revoked.roar>
  domctl inspect    file=<.cert|revoked.roar> dom=<name> ca_pub=<64hex>
  domctl invite-v2  offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only]
                    ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT (32-byte token on stdin)
  domctl invite     --domain <name> --uid <u32> [--user <label>] [--groups <0x...|dec>]
                    [--role user|node]
                    [--issuer-groups <0x...|dec>] --ca-kid <u16> --ca-pub <64hex|path>
                    [--ca-key <path>] --edge-cert <path> --edge-dial <string>
                    --mode ticket [--ttl <secs>] --enroll-url <url>
                    [--invites-dir <dir>] [--qr-utf8] [--qr-draw] [--dark-bg] [--uri-only]
                    --mode offline --ca-priv <path> --peer-pub <64hex|path>
                    --serial <u32> [--from <u16>] [--expires <u16>] [--psk <64hex|path>]
                    [--qr-utf8] [--qr-draw] [--dark-bg] [--uri-only]
  domctl users      add  dom=<name> [file=<users>] name=<name> (uid=<u32> | bit=<0..63>)
                         [leader=<name>] [members=a,b,...]
                    rm   dom=<name> [file=<users>] name=<name>
                    list dom=<name> [file=<users>] [ca_pub=<64hex>]
                    sign dom=<name> [file=<users>] ca_key=<path> [kid=<u16>] [seq=<u64>]
  domctl rbac       <compile|explain|member-add|role-grant|user-deny|...> [flags]"
    );
}

fn random32() -> Result<[u8; 32], String> {
    // `/dev/urandom` is an endless stream on the host: read exactly 32
    // bytes, never `fs::read` to EOF.
    for path in ["#c/urandom", "/dev/urandom"] {
        if let Ok(mut f) = fs::File::open(path) {
            let mut seed = [0u8; 32];
            if f.read_exact(&mut seed).is_ok() {
                return Ok(seed);
            }
        }
    }
    Err("no random source (#c/urandom or /dev/urandom)".to_string())
}

fn read_seed(path: &str) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    hex32(text.trim()).map_err(|e| format!("{path}: {e}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(sub) = args.first().map(String::as_str) else {
        usage();
        std::process::exit(1);
    };
    let rest = &args[1..];
    let result = match sub {
        "init-ca" => cmd_init_ca(rest),
        "gen-node" => cmd_gen_node(rest),
        "sign-pub" => cmd_sign_pub(rest),
        "issue-cert" => cmd_issue_cert(rest),
        "pack-crl" => cmd_pack_crl(rest),
        "inspect" => cmd_inspect(rest),
        "invite" => cmd_invite(rest),
        #[cfg(feature = "invite-v2")]
        "invite-v2" => domctl::invite_v2::run(
            rest,
            std::io::stdin().lock(),
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        ),
        #[cfg(not(feature = "invite-v2"))]
        "invite-v2" => Err("build domctl with --features invite-v2".into()),
        "users" => cmd_users(rest),
        "rbac" => domctl::rbac_cmd::run_rbac_cli(rest),
        _ => Err(format!("unknown subcommand {sub}")),
    };
    if let Err(e) = result {
        eprintln!("domctl {sub}: {e}");
        std::process::exit(1);
    }
}

fn cmd_init_ca(args: &[String]) -> Result<(), String> {
    let dom = arg(args, "dom").ok_or("missing dom=")?;
    let kid = arg_u16(args, "kid", 1)?;
    let epoch = arg_u16(args, "epoch", 1)?;
    let out = arg(args, "out").ok_or("missing out=")?;
    let ca_key = arg(args, "ca_key").ok_or("missing ca_key=")?;
    let ca_seed = random32()?;
    let psk = random32()?;
    let line = init_ca(Path::new(out), dom, kid, epoch, &ca_seed, &psk)?;
    fs::write(ca_key, format!("{}\n", hex_encode(&ca_seed)))
        .map_err(|e| format!("{ca_key}: {e}"))?;
    println!("{line}");
    println!("# domain PSK: {}", Path::new(out).join("dom.psk").display());
    Ok(())
}

fn cmd_gen_node(args: &[String]) -> Result<(), String> {
    let out = arg(args, "out").ok_or("missing out=")?;
    let seed = random32()?;
    let (public, node) = gen_node(&seed);
    fs::write(out, format!("{}\n", hex_encode(&seed))).map_err(|e| format!("{out}: {e}"))?;
    println!("pub={}", hex_encode(&public));
    println!("node={}", hex_encode(&node));
    Ok(())
}

/// The Ed25519 public key a node's seed signs beacons with: factotum's
/// `mesh_beacon_sign` falls back to `!priv` (the same 32-byte seed).
fn cmd_sign_pub(args: &[String]) -> Result<(), String> {
    let path = arg(args, "priv_file").ok_or("missing priv_file=")?;
    let seed = read_seed(path)?;
    println!("sign={}", hex_encode(&DalekEd25519.pubkey_from_seed(&seed)));
    Ok(())
}

fn cmd_issue_cert(args: &[String]) -> Result<(), String> {
    let dom = arg(args, "dom").ok_or("missing dom=")?;
    let ca_key = arg(args, "ca_key").ok_or("missing ca_key=")?;
    let kid = arg_u16(args, "kid", 1)?;
    let public = hex32(arg(args, "pub").ok_or("missing pub=")?)?;
    let serial = arg_u32(args, "serial")?;
    let uid = match arg(args, "uid") {
        Some(v) => v.parse::<u32>().map_err(|_| "uid: not a u32".to_string())?,
        None => 0,
    };
    let groups = match arg(args, "groups") {
        Some(v) => parse_number(v)?,
        None => 0,
    };
    let from = arg_u16(args, "from", 1)?;
    let expires = arg_u16(args, "expires", 0xFFFF)?;
    let role = role_mask(arg(args, "role"));
    let ca_seed = read_seed(ca_key)?;
    let sign_pub = read_optional_sign_pub(args)?;
    if sign_pub.is_some() && (role & CertFlags::AUTHORITY) == 0 {
        return Err("sign_pub requires role=authority".to_string());
    }
    let mut cert =
        issue_cert(&ca_seed, dom, kid, &public, serial, uid, groups, from, expires, role);
    if let Some(sign_pub) = sign_pub {
        cert.node_id = authority_binding_id(&public, &sign_pub);
        cert.sign_in_place(&DalekEd25519, &ca_seed);
        if let Some(path) = arg(args, "auth_out") {
            let record = encode_delegated_auth_record(&cert, &sign_pub);
            write_atomic(Path::new(path), &record)?;
            println!("auth={}", path);
        }
    }
    let out_dir = arg(args, "out_dir").unwrap_or(".");
    let path = Path::new(out_dir).join(format!("{}.cert", hex_encode(&cert.node_id)));
    fs::create_dir_all(out_dir).map_err(|e| format!("{out_dir}: {e}"))?;
    fs::write(&path, cert.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("cert={}", hex_encode(&cert.to_bytes()));
    if let Some(priv_file) = arg(args, "priv_file") {
        let seed = read_seed(priv_file)?;
        println!("{}", node_ctl_line(dom, &seed, &cert));
    }
    println!("# wrote {}", path.display());
    Ok(())
}

fn cmd_pack_crl(args: &[String]) -> Result<(), String> {
    let dom = arg(args, "dom").ok_or("missing dom=")?;
    let ca_key = arg(args, "ca_key").ok_or("missing ca_key=")?;
    let kid = arg_u16(args, "kid", 1)?;
    let min_epoch = arg_u16(args, "min_epoch", 0)?;
    let out = arg(args, "out").ok_or("missing out=")?;
    let mut seq = next_crl_seq(Path::new(out));
    if let Some(v) = arg(args, "seq") {
        seq = seq.max(parse_number(v).map_err(|e| format!("seq: {e}"))?);
    }
    if seq == 0 {
        seq = 1;
    }
    let serials = parse_list(arg(args, "serials"))?;
    let uids = parse_list(arg(args, "uids"))?;
    // The published epoch never moves backwards; it defaults to the file's.
    let previous = crl_epoch(Path::new(out));
    let epoch = arg_u16(args, "epoch", previous)?;
    if epoch < previous {
        return Err(format!("epoch {epoch} is before the published epoch {previous}"));
    }
    let ca_seed = read_seed(ca_key)?;
    let bytes = pack_crl_at(&ca_seed, dom, kid, seq, min_epoch, epoch, &serials, &uids);
    write_atomic(Path::new(out), &bytes)?;
    println!("crl dom={dom} seq={seq} epoch={epoch} serials={} uids={}", serials.len(), uids.len());
    Ok(())
}

fn cmd_inspect(args: &[String]) -> Result<(), String> {
    let file = arg(args, "file").ok_or("missing file=")?;
    let dom = arg(args, "dom").ok_or("missing dom=")?;
    let ca_pub = hex32(arg(args, "ca_pub").ok_or("missing ca_pub=")?)?;
    let raw = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    if raw.len() >= 4 && &raw[0..4] == b"R9CR" {
        println!("{}", inspect_crl(&raw, &ca_pub, dom)?);
    } else {
        println!("{}", inspect_cert(&raw, &ca_pub, dom)?);
    }
    Ok(())
}

/// `users add|rm|list|sign`: the signed `/n/dom/<dom>/users` directory.
fn cmd_users(args: &[String]) -> Result<(), String> {
    let verb = args.first().map(String::as_str).ok_or("missing add|rm|list|sign")?;
    let args = &args[1..];
    let dom = arg(args, "dom").ok_or("missing dom=")?;
    let file = arg(args, "file").map_or_else(|| users_default_path(dom), str::to_string);
    let path = Path::new(&file);
    match verb {
        "add" => {
            let name = arg(args, "name").ok_or("missing name=")?;
            let id = match (arg(args, "uid"), arg(args, "bit")) {
                (Some(_), None) => RowId::User(arg_u32(args, "uid")?),
                (None, Some(bit)) => match bit.parse::<u8>() {
                    Ok(bit) if bit <= 63 => RowId::Group(bit),
                    _ => return Err("bit: not in 0..=63".to_string()),
                },
                _ => return Err("want exactly one of uid= or bit=".to_string()),
            };
            let members: Vec<String> = match arg(args, "members") {
                None | Some("") => Vec::new(),
                Some(m) => m.split(',').map(str::to_string).collect(),
            };
            users_add(path, id, name, arg(args, "leader").unwrap_or(""), &members)?;
            println!("# {file} changed; run domctl users sign");
        }
        "rm" => {
            users_rm(path, arg(args, "name").ok_or("missing name=")?)?;
            println!("# {file} changed; run domctl users sign");
        }
        "list" => {
            let ca_pub = arg(args, "ca_pub").map(hex32).transpose()?;
            print!("{}", users_list(path, ca_pub.as_ref().map(|k| (dom, k)))?);
        }
        "sign" => {
            let ca_seed = read_seed(arg(args, "ca_key").ok_or("missing ca_key=")?)?;
            let kid = arg_u16(args, "kid", 1)?;
            let seq = arg(args, "seq").map(parse_number).transpose()?;
            let seq = users_sign(path, dom, kid, &ca_seed, seq)?;
            println!("users dom={dom} seq={seq} sig={}", users_sig_path(path).display());
        }
        other => return Err(format!("unknown users verb {other}")),
    }
    Ok(())
}

/// Translate `--flag value` / `--flag=value` into the tree's `flag=value`
/// argument form; hyphens become underscores.
fn normalize_flags(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(flag) = a.strip_prefix("--") {
            if let Some((k, v)) = flag.split_once('=') {
                out.push(format!("{}={}", k.replace('-', "_"), v));
            } else if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                out.push(format!("{}={}", flag.replace('-', "_"), args[i + 1]));
                i += 1;
            } else {
                out.push(format!("{}=1", flag.replace('-', "_")));
            }
        } else {
            out.push(a.clone());
        }
        i += 1;
    }
    out
}

fn arg_number(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => parse_number(v).map_err(|e| format!("{name}: {e}")),
    }
}

fn read_seed_or_hex(path_or_hex: &str) -> Result<[u8; 32], String> {
    let text = match fs::read_to_string(path_or_hex) {
        Ok(text) => text,
        Err(_) => path_or_hex.to_string(),
    };
    hex32(text.trim()).map_err(|e| format!("{path_or_hex}: {e}"))
}

fn read_cert_file(path: &str) -> Result<MeshCert, String> {
    let raw = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if raw.len() == crypto::cert::MESH_CERT_LEN {
        return MeshCert::from_bytes(&raw).map_err(|e| format!("{path}: {e:?}"));
    }
    let text = std::str::from_utf8(&raw).map_err(|_| format!("{path}: not a certificate"))?;
    let bytes = domctl::hex_decode(text.trim()).map_err(|e| format!("{path}: {e}"))?;
    MeshCert::from_bytes(&bytes).map_err(|e| format!("{path}: {e:?}"))
}

fn read_optional_sign_pub(args: &[String]) -> Result<Option<[u8; 32]>, String> {
    if let Some(sign_pub) = arg(args, "sign_pub") {
        return read_seed_or_hex(sign_pub).map(Some);
    }
    if let Some(path) = arg(args, "sign_priv") {
        let seed = read_seed(path)?;
        return Ok(Some(DalekEd25519.pubkey_from_seed(&seed)));
    }
    Ok(None)
}

fn now_unix() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "system clock is before the Unix epoch".to_string())
}

fn cmd_invite(raw_args: &[String]) -> Result<(), String> {
    let args = normalize_flags(raw_args);
    let mode = arg(&args, "mode").unwrap_or("ticket");
    let domain = arg(&args, "domain").ok_or("missing --domain")?;
    let groups = arg_number(&args, "groups", 0)?;
    let ca_kid = arg_u16(&args, "ca_kid", 1)?;
    let ca_pub = match arg(&args, "ca_pub") {
        Some(v) => read_seed_or_hex(v)?,
        None => {
            let key = arg(&args, "ca_key")
                .or_else(|| arg(&args, "ca_priv"))
                .ok_or("missing --ca-pub, --ca-key or --ca-priv")?;
            DalekEd25519.pubkey_from_seed(&read_seed(key)?)
        }
    };
    let edge_cert = read_cert_file(arg(&args, "edge_cert").ok_or("missing --edge-cert")?)?;
    let edge_dial = arg(&args, "edge_dial").ok_or("missing --edge-dial")?;

    let summary = match mode {
        "ticket" => {
            let user = arg(&args, "user").unwrap_or("invitee");
            let uid = arg_u32(&args, "uid")?;
            let ttl = arg_u32(&args, "ttl").unwrap_or(300);
            let issuer_allowed_groups = arg_number(&args, "issuer_groups", u64::MAX)?;
            let enroll_endpoint = arg(&args, "enroll_url").ok_or("missing --enroll-url")?;
            let invites_dir = arg(&args, "invites_dir").unwrap_or("/adm/invites");
            let token = random32()?;
            let params = TicketParams {
                domain,
                user,
                principal_uid: uid,
                role: arg(&args, "role").unwrap_or("user"),
                groups_mask: groups,
                issuer_allowed_groups,
                ttl_secs: ttl,
                now_unix: now_unix()?,
                ca_kid,
                ca_ed25519_pub: ca_pub,
                edge_cert,
                edge_dial,
                enroll_endpoint,
                invites_dir,
            };
            invite::build_online_ticket_invite(&params, &token)?
        }
        "offline" => {
            let ca_priv = arg(&args, "ca_priv").ok_or("missing --ca-priv")?;
            let seed = read_seed(ca_priv)?;
            let peer_pub = read_seed_or_hex(arg(&args, "peer_pub").ok_or("missing --peer-pub")?)?;
            let serial = arg_u32(&args, "serial")?;
            let from = arg_u16(&args, "from", 1)?;
            let expires = arg_u16(&args, "expires", 0xFFFF)?;
            if let Some(allowed) = arg(&args, "issuer_groups") {
                let allowed = parse_number(allowed)?;
                if (groups & !allowed) != 0 {
                    return Err("requested groups_mask exceeds issuer authority groups_mask".into());
                }
            }
            let user_cert = issue_cert(
                &seed,
                domain,
                ca_kid,
                &peer_pub,
                serial,
                arg_u32(&args, "uid")?,
                groups,
                from,
                expires,
                CertFlags::NODE | CertFlags::USER,
            );
            let params = OfflineBundleParams {
                domain,
                label_user: arg(&args, "user").unwrap_or("invitee"),
                ca_kid,
                ca_ed25519_pub: ca_pub,
                user_cert,
                edge_cert,
                edge_dial,
                domain_psk: arg(&args, "psk").map(read_seed_or_hex).transpose()?,
            };
            invite::build_offline_bundle_invite(&params)?
        }
        other => return Err(format!("unknown --mode {other}")),
    };

    let qr = QrMatrix::encode_bytes_ecc_m(summary.qr_uri.as_bytes())?;
    if arg(&args, "uri_only").is_some() {
        println!("{}", summary.qr_uri);
        return Ok(());
    }

    if let Some(path) = &summary.ticket_path {
        eprintln!("# ticket={path}");
    }
    eprintln!(
        "# domain={} user={} sas={:03}-{:03} qr=v{} {}x{}",
        summary.domain,
        summary.label_user,
        summary.sas_digits / 1_000,
        summary.sas_digits % 1_000,
        qr.version,
        qr.size,
        qr.size
    );
    if arg(&args, "qr_draw").is_some() {
        match render_draw::present_qr_draw_window(&qr, &summary) {
            Ok(()) => return Ok(()),
            Err(err) => {
                eprintln!("# --qr-draw unavailable: {err}; rendering --qr-utf8 instead");
            }
        }
    }
    let dark_bg = arg(&args, "dark_bg").is_some();
    let mut stdout = std::io::stdout().lock();
    render_utf8::write_qr_utf8(&mut stdout, &qr, &summary, dark_bg)
        .map_err(|e| format!("failed writing QR to /dev/cons: {e}"))?;
    Ok(())
}
