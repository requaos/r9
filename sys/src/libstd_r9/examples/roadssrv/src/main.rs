//! `roadssrv` provisioning CLI: print the single-operator authority's public
//! key or sign a CRL. The library implements the 9P tree in `vfs`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use crypto::identity::Uid;
use roadssrv::{CrlPublisher, SingleOperatorSigner};

fn usage() -> ! {
    eprintln!(
        "usage:
  roadssrv ca-pub   --key <seed-file> --dom <roads-domain> [--kid <u16>]
  roadssrv sign-crl --key <seed-file> --dom <roads-domain> --out <path>
                     [--kid <u16>] [--seq <u64>] [--serials <a,b,...>] [--uids <a,b,...>]
  roadssrv help"
    );
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        usage();
    };
    let rest = &args[1..];
    let result = match command {
        "help" | "--help" | "-h" => {
            usage();
        }
        "ca-pub" => cmd_ca_pub(rest),
        "sign-crl" => cmd_sign_crl(rest),
        other => Err(format!("unknown roadssrv command `{other}`")),
    };
    if let Err(error) = result {
        eprintln!("roadssrv {command}: {error}");
        std::process::exit(1);
    }
}

fn cmd_ca_pub(args: &[String]) -> Result<(), String> {
    let domain = flag(args, "dom").ok_or("missing --dom")?;
    let key_path = flag(args, "key").ok_or("missing --key")?;
    let kid = parse_u16(flag(args, "kid").as_deref(), 1)?;
    let signer = SingleOperatorSigner::new(read_seed(&key_path)?, kid, domain)
        .map_err(|error| error.to_string())?;
    println!(
        "key proto=roads_ca dom={} kid={} pub={}",
        signer.roads_domain,
        signer.ca_kid,
        hex(&signer.ca_pub)
    );
    Ok(())
}

fn cmd_sign_crl(args: &[String]) -> Result<(), String> {
    let domain = flag(args, "dom").ok_or("missing --dom")?;
    let key_path = flag(args, "key").ok_or("missing --key")?;
    let out = flag(args, "out").ok_or("missing --out")?;
    let kid = parse_u16(flag(args, "kid").as_deref(), 1)?;
    let seq = parse_u64(flag(args, "seq").as_deref(), 1)?;
    let signer = SingleOperatorSigner::new(read_seed(&key_path)?, kid, domain)
        .map_err(|error| error.to_string())?;
    let mut publisher =
        CrlPublisher::with_state(signer.ca_kid, signer.roads_hash, seq.saturating_sub(1), 1);
    for serial in parse_u64_list(flag(args, "serials").as_deref())? {
        publisher.revoke_serial(serial);
    }
    for uid in parse_u64_list(flag(args, "uids").as_deref())? {
        publisher.revoke_uid(Uid::new(uid).map_err(|_| "UID must be nonzero".to_owned())?);
    }
    let published = signer.sign_crl(&mut publisher);
    write_atomic(&out, &published.bytes)?;
    println!(
        "crl dom={} seq={} serials={} uids={} out={out}",
        signer.roads_domain,
        published.crl_seq,
        publisher.serial_count(),
        publisher.uid_count()
    );
    Ok(())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    let dashed = format!("--{name}");
    let dashed_eq = format!("--{name}=");
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == dashed {
            return args.get(index + 1).cloned();
        }
        if let Some(value) = args[index].strip_prefix(&dashed_eq) {
            return Some(value.to_owned());
        }
        index += 1;
    }
    None
}

fn parse_u16(raw: Option<&str>, default: u16) -> Result<u16, String> {
    raw.map_or(Ok(default), |text| text.parse().map_err(|_| format!("not a u16: {text}")))
}

fn parse_u64(raw: Option<&str>, default: u64) -> Result<u64, String> {
    raw.map_or(Ok(default), |text| text.parse().map_err(|_| format!("not a u64: {text}")))
}

fn parse_u64_list(raw: Option<&str>) -> Result<Vec<u64>, String> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    raw.split(',')
        .filter(|item| !item.trim().is_empty())
        .map(|item| item.trim().parse().map_err(|_| format!("not a u64: {item}")))
        .collect()
}

fn read_seed(path: &str) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    decode_hex32(text.trim())
}

fn decode_hex32(text: &str) -> Result<[u8; 32], String> {
    if !text.len().is_multiple_of(2) || text.len() != 64 {
        return Err("seed must be 64 hex characters".to_owned());
    }
    let mut out = [0u8; 32];
    for (index, chunk) in text.as_bytes().chunks_exact(2).enumerate() {
        let pair = core::str::from_utf8(chunk).map_err(|_| "seed is not UTF-8".to_owned())?;
        out[index] = u8::from_str_radix(pair, 16).map_err(|_| "seed is not hex".to_owned())?;
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_atomic(path: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temporary = format!("{path}.tmp");
    fs::write(&temporary, bytes).map_err(|error| format!("{temporary}: {error}"))?;
    fs::rename(&temporary, path).map_err(|error| format!("{path}: {error}"))
}
