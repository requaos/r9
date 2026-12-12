//! `domctl` — the thin `libstd_r9` shell for the Domain Authority CLI.
//!
//! The pure core lives in `lib.rs`; this shell only parses arguments, reads
//! the host/r9 files and prints the `ctl` lines.  `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Read;
use std::path::Path;

use domctl::{
    arg, arg_u16, arg_u32, gen_node, hex_encode, hex32, init_ca, inspect_cert, inspect_crl,
    issue_cert, next_crl_seq, node_ctl_line, pack_crl, parse_list, parse_number, role_mask,
    write_atomic,
};

fn usage() {
    eprintln!(
        "usage:
  domctl init-ca    dom=<name> kid=<u16> [epoch=<u16>] out=<dir> ca_key=<path>
  domctl gen-node   out=<keyfile>
  domctl issue-cert dom=<name> ca_key=<path> kid=<u16> pub=<64hex> serial=<u32>
                    [uid=<u32>] [groups=<0x...|dec>] [from=<u16>] [expires=<u16>]
                    [role=node,user,authority] [out_dir=<peers_dir>] [priv_file=<path>]
  domctl pack-crl   dom=<name> ca_key=<path> kid=<u16> [seq=<u64>] [min_epoch=<u16>]
                    [serials=1,2,...] [uids=10,20,...] out=<revoked.roar>
  domctl inspect    file=<.cert|revoked.roar> dom=<name> ca_pub=<64hex>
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
        "issue-cert" => cmd_issue_cert(rest),
        "pack-crl" => cmd_pack_crl(rest),
        "inspect" => cmd_inspect(rest),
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
    let cert = issue_cert(&ca_seed, dom, kid, &public, serial, uid, groups, from, expires, role);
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
    let ca_seed = read_seed(ca_key)?;
    let bytes = pack_crl(&ca_seed, dom, kid, seq, min_epoch, &serials, &uids);
    write_atomic(Path::new(out), &bytes)?;
    println!("crl dom={dom} seq={seq} serials={} uids={}", serials.len(), uids.len());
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
