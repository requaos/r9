//! `enrollsrv` — the enrollment claim responder and proof-of-possession
//! daemon.  Serves the synthetic `/mnt/enroll` namespace (`claim`, `pop`)
//! over 9P.
//!
//! The pure core lives in `lib.rs`; this shell reads the keys and
//! certificates, binds the listener, and runs the serve loop.

#![forbid(unsafe_code)]

use std::fs;
use std::net::TcpListener;

use crypto::cert::{DalekEd25519, Ed25519Signer, MESH_CERT_LEN, MeshCert};
use enrollsrv::cert_signer::EnrollmentSigner;
use enrollsrv::namespace::EnrollHandler;
use enrollsrv::service::EnrollmentService;
use enrollsrv::ticket_store::TicketStore;

fn usage() {
    #[cfg(all(feature = "issue-v2", any(target_os = "macos", target_os = "linux")))]
    eprintln!(
        "usage: enrollsrv provision-route-v2 TRUST CRL RECEIPT WITNESS_PUB_HEX GATEWAY_CRED GATEWAY_PUB_HEX NEW_GATEWAY_DIR NEW_AUTHORITY_DIR"
    );
    eprintln!(
        "usage:
  enrollsrv serve addr=<host:port> dom=<name> ca_priv=<seed path>
                    [ca_kid=<u16>] [ca_pub=<64hex|path>] [issuer_kid=<u16>]
                    [subca_cert=<152-byte path>] edge_cert=<152-byte path>
                    invites_dir=<dir> serial_ledger=<path>
                    [epoch=<u16>] [lifetime=<u16>]
                    [serial_start=<u32>] [serial_ceiling=<u32>]
                    [crl_path=<revoked.roar>]
                    pop_notify_key=<64hex> [pop_ttl=<u16>]
                    [psk=<64hex|path>]   the domain PSK each bundle carries, wrapped"
    );
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(&format!("{name}=")))
}

fn arg_u16(args: &[String], name: &str, default: u16) -> Result<u16, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("{name}: not a u16")),
    }
}

fn arg_u32(args: &[String], name: &str, default: u32) -> Result<u32, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("{name}: not a u32")),
    }
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad hex: {s}"))?);
    }
    Ok(out)
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    hex_decode(s)?.try_into().map_err(|_| format!("expected 32 bytes: {s}"))
}

fn read_hex32(path_or_hex: &str) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path_or_hex).unwrap_or_else(|_| path_or_hex.to_string());
    hex32(text.trim()).map_err(|e| format!("{path_or_hex}: {e}"))
}

fn read_seed(path: &str) -> Result<[u8; 32], String> {
    read_hex32(path)
}

fn read_cert(path: &str) -> Result<MeshCert, String> {
    let raw = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if raw.len() == MESH_CERT_LEN {
        return MeshCert::from_bytes(&raw).map_err(|e| format!("{path}: {e:?}"));
    }
    let text = std::str::from_utf8(&raw).map_err(|_| format!("{path}: not a certificate"))?;
    let bytes = hex_decode(text.trim()).map_err(|e| format!("{path}: {e}"))?;
    MeshCert::from_bytes(&bytes).map_err(|e| format!("{path}: {e:?}"))
}

#[cfg(all(feature = "issue-v2", any(target_os = "macos", target_os = "linux")))]
fn provision_route(args: &[String]) -> Result<(), String> {
    use crypto::identity::{MAX_CREDENTIAL_LEN, ParsedCredential};
    use enrollsrv::issue_v2::durable::ExpiryRoute;
    use r9_identity_store::{RECEIPT_LEN, verify_receipt};
    use std::io::Read;

    let [trust, crl, receipt, witness, credential, peer, sender, receiver] = args else {
        usage();
        return Err("wrong argument count".into());
    };
    let file = |path: &str| fs::File::open(path).map_err(|e| format!("{path}: {e}"));
    let snapshot =
        r9_enroll_v2::Snapshot::read(file(trust)?, file(crl)?).map_err(|e| e.to_string())?;
    let public = r9_enroll_v2::hex32(witness).map_err(|e| e.to_string())?;
    let mut ack = Vec::new();
    file(receipt)?.take(RECEIPT_LEN as u64 + 1).read_to_end(&mut ack).map_err(|e| e.to_string())?;
    let floor = verify_receipt(&ack, &public).map_err(|_| "invalid witness receipt")?.crl;
    if snapshot.publication() != (floor.signer, floor.digest, floor.published_unix) {
        return Err("publication differs from witness".into());
    }
    let mut bytes = Vec::new();
    file(credential)?
        .take(MAX_CREDENTIAL_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let gateway = ParsedCredential::from_bytes(&bytes).map_err(|_| "invalid gateway credential")?;
    let peer = r9_enroll_v2::hex32(peer).map_err(|e| e.to_string())?;
    let state = snapshot.trust(&peer).map_err(|e| e.to_string())?;
    let fresh = state.crl.fresh(state.now_unix).map_err(|_| "stale publication")?;
    let epoch = crypto::crl::current_epoch(fresh.fields().current_epoch, state.epoch_floor);
    let verified =
        gateway.verify(state.pin, &peer, epoch, &fresh).map_err(|_| "gateway refused")?;
    let commitment = ExpiryRoute::provision(&verified, sender.as_ref(), receiver.as_ref())
        .map_err(|e| format!("provisioning failed: {e:?}"))?;
    println!("commitment={}", domctl::hex_encode(&commitment));
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sub = args.first().map(String::as_str).unwrap_or("serve");
    let rest = args.get(1..).unwrap_or_default();
    let result = match sub {
        "serve" => serve(rest),
        #[cfg(all(feature = "issue-v2", any(target_os = "macos", target_os = "linux")))]
        "provision-route-v2" => provision_route(rest),
        _ => {
            usage();
            std::process::exit(1);
        }
    };
    if let Err(e) = result {
        eprintln!("enrollsrv {sub}: {e}");
        std::process::exit(1);
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    let addr = arg(args, "addr").unwrap_or("0.0.0.0:5640");
    let domain = arg(args, "dom").ok_or("missing dom=")?;
    let ca_priv = arg(args, "ca_priv").ok_or("missing ca_priv=")?;
    let mut seed = read_seed(ca_priv)?;
    let ca_kid = arg_u16(args, "ca_kid", 1)?;
    let issuer_kid = arg_u16(args, "issuer_kid", ca_kid)?;
    let ca_pub = match arg(args, "ca_pub") {
        Some(v) => read_hex32(v)?,
        None => DalekEd25519.pubkey_from_seed(&seed),
    };
    let edge_cert = read_cert(arg(args, "edge_cert").ok_or("missing edge_cert=")?)?;
    let subca_cert = match arg(args, "subca_cert") {
        Some(path) => Some(read_cert(path)?),
        None => None,
    };
    let invites_dir = arg(args, "invites_dir").ok_or("missing invites_dir=")?;
    let serial_ledger = arg(args, "serial_ledger").ok_or("missing serial_ledger=")?;
    if let Some(parent) = std::path::Path::new(serial_ledger).parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let epoch = arg_u16(args, "epoch", 1)?;
    let lifetime = arg_u16(args, "lifetime", 100)?;
    let serial_start = arg_u32(args, "serial_start", 100_000)?;
    let serial_ceiling = arg_u32(args, "serial_ceiling", 199_999)?;
    let mut pop_notify_key =
        read_hex32(arg(args, "pop_notify_key").ok_or("missing pop_notify_key=")?)?;
    let pop_ttl = arg_u16(args, "pop_ttl", 120)?;
    let crl_path = arg(args, "crl_path").map(std::path::PathBuf::from);

    let signer = EnrollmentSigner::new(
        domain,
        ca_kid,
        ca_pub,
        issuer_kid,
        seed,
        subca_cert,
        edge_cert,
        epoch,
        lifetime,
        serial_start,
        serial_ceiling,
        serial_ledger,
    );
    seed.fill(0);
    core::hint::black_box(&seed);
    let signer = signer?;
    let service = EnrollmentService::new(
        TicketStore::new(invites_dir),
        signer,
        pop_notify_key,
        pop_ttl,
        crl_path,
    );
    pop_notify_key.fill(0);
    core::hint::black_box(&pop_notify_key);
    let service = match arg(args, "psk") {
        Some(v) => {
            let mut psk = read_hex32(v)?;
            let service = service.with_domain_psk(psk);
            psk.fill(0);
            service
        }
        None => service,
    };
    let mut handler = EnrollHandler::new(service);

    let listener = TcpListener::bind(addr).map_err(|e| format!("bind {addr}: {e}"))?;
    println!("enrollsrv: serving 9P on {addr} for {domain}");
    for stream in listener.incoming() {
        match stream {
            Ok(mut conn) => {
                if let Err(e) = r9_9p::serve(&mut conn, &mut handler) {
                    eprintln!("enrollsrv: connection: {e}");
                }
            }
            Err(e) => eprintln!("enrollsrv: accept: {e}"),
        }
    }
    Ok(())
}
