//! `enrollsrv` — the canonical enrollment claim responder and
//! proof-of-possession daemon. Serves the synthetic `/mnt/enroll` namespace
//! (`claim`, `pop`) over 9P.

#![forbid(unsafe_code)]

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::{Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN, ParsedCredential, RootPin};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::{Blake3, blake3_hash};
use domctl::issue::LedgerWitness;
use domctl::issue::r9_issuer::{Binding, Checkpoint as LedgerCheckpoint, Issuer, IssuerId};
use enrollsrv::issue::durable::ExpiryRoute;
use enrollsrv::namespace::EnrollHandler;
use enrollsrv::service::{EnrollmentService, IssuerMaterial, ServiceConfig};
use r9_enroll::Snapshot;
use r9_identity_store::{CrlFloor, PinHistory, PolicyLimits, Publication, Store};

fn usage() {
        eprintln!(
        "usage: enrollsrv provision-route TRUST CRL RECEIPT WITNESS_PUB_HEX GATEWAY_CRED GATEWAY_PUB_HEX NEW_GATEWAY_DIR NEW_AUTHORITY_DIR"
    );
    eprintln!(
        "usage:
  enrollsrv serve addr=<host:port> dom=<name> ca_priv=<seed path>
                    trust=<snapshot record path> crl=<revoked.roar path>
                    gateway_cred=<R9CRED path> invites_dir=<dir>
                    owner_dir=<dir> ticketbook_dir=<dir> publication_dir=<dir>
                    ledger_dir=<dir> witness_dir=<dir>
                    [ca_kid=<u16>] [ca_pub=<64hex|path>] [issuer_kid=<u16>]
                    [lifetime=<u16>] [pop_notify_key=<64hex|path>] [pop_ttl=<u16>]
                    [capacity=<usize>] [psk=<64hex|path>]"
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

fn arg_usize(args: &[String], name: &str, default: usize) -> Result<usize, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("{name}: not a usize")),
    }
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    r9_enroll::hex32(s).map_err(|e| e.to_string())
}

fn read_hex32(path_or_hex: &str) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path_or_hex).unwrap_or_else(|_| path_or_hex.to_string());
    hex32(text.trim()).map_err(|e| format!("{path_or_hex}: {e}"))
}

fn read_seed(path: &str) -> Result<[u8; 32], String> {
    read_hex32(path)
}

fn read_gateway(path: &str) -> Result<ParsedCredential, String> {
    let raw = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if raw.len() > MAX_CREDENTIAL_LEN {
        return Err(format!("{path}: credential too large"));
    }
    ParsedCredential::from_bytes(&raw).map_err(|e| format!("{path}: {e:?}"))
}

fn pin_history(pin: &RootPin) -> [u8; 32] {
    let mut hash = Blake3::new();
    hash.update(b"r9 publication pins\0");
    hash.update(&pin.domain.0);
    hash.update(pin.key.issuer_id.as_bytes());
    hash.update(&pin.key.kid.get().to_le_bytes());
    hash.update(&pin.key.ed25519_pub);
    hash.finalize()
}

fn ensure_ledger(
    root: &Path,
    issuer: IssuerId,
    binding: Binding,
) -> Result<LedgerCheckpoint, String> {
    if !root.exists() {
        fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
        let ledger = Issuer::register(root, issuer, binding).map_err(|e| format!("{e:?}"))?;
        let cp = ledger.checkpoint().map_err(|e| format!("{e:?}"))?;
        drop(ledger);
        Ok(cp)
    } else {
        let record = Issuer::inspect(root, issuer).map_err(|e| format!("{e:?}"))?;
        Ok(record.checkpoint())
    }
}

fn provision_route(args: &[String]) -> Result<(), String> {
    use r9_identity_store::{RECEIPT_LEN, verify_receipt};
    use std::io::Read;

    let [trust, crl, receipt, witness, credential, peer, sender, receiver] = args else {
        usage();
        return Err("wrong argument count".into());
    };
    let file = |path: &str| fs::File::open(path).map_err(|e| format!("{path}: {e}"));
    let snapshot = Snapshot::read(file(trust)?, file(crl)?).map_err(|e| e.to_string())?;
    let public = r9_enroll::hex32(witness).map_err(|e| e.to_string())?;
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
    let peer = r9_enroll::hex32(peer).map_err(|e| e.to_string())?;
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
        "provision-route" => provision_route(rest),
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
    if issuer_kid != ca_kid {
        return Err("canonical serving signs with the pinned root issuer key".into());
    }
    let ca_pub = match arg(args, "ca_pub") {
        Some(v) => read_hex32(v)?,
        None => DalekEd25519.pubkey_from_seed(&seed),
    };
    let trust_path = arg(args, "trust").ok_or("missing trust=")?;
    let crl_path = arg(args, "crl").ok_or("missing crl=")?;
    let trust_record = fs::read(trust_path).map_err(|e| format!("{trust_path}: {e}"))?;
    let crl_bytes = fs::read(crl_path).map_err(|e| format!("{crl_path}: {e}"))?;
    let snapshot = Snapshot::read(trust_record.as_slice(), crl_bytes.as_slice())
        .map_err(|e| format!("trust snapshot: {e}"))?;
    let (pin, _crl_digest, published_unix) = snapshot.publication();
    if Domain::from_name(domain) != pin.domain {
        return Err("dom= does not match the trust snapshot domain".into());
    }
    if pin.key.kid.get() != ca_kid || pin.key.ed25519_pub != ca_pub {
        return Err("ca_priv/ca_kid do not match the pinned root authority".into());
    }
    let gateway_path = arg(args, "gateway_cred").ok_or("missing gateway_cred=")?;
    let gateway = read_gateway(gateway_path)?;
    let invites_dir = PathBuf::from(arg(args, "invites_dir").ok_or("missing invites_dir=")?);
    let owner_dir = PathBuf::from(
        arg(args, "owner_dir").ok_or("missing owner_dir=")?,
    );
    let ticketbook_dir = PathBuf::from(
        arg(args, "ticketbook_dir").ok_or("missing ticketbook_dir=")?,
    );
    let publication_dir = PathBuf::from(
        arg(args, "publication_dir").ok_or("missing publication_dir=")?,
    );
    let ledger_dir = PathBuf::from(arg(args, "ledger_dir").ok_or("missing ledger_dir=")?);
    let witness_dir = PathBuf::from(arg(args, "witness_dir").ok_or("missing witness_dir=")?);
    let lifetime = arg_u16(args, "lifetime", 100)?;
    let mut pop_notify_key =
        read_hex32(arg(args, "pop_notify_key").ok_or("missing pop_notify_key=")?)?;
    let pop_ttl = arg_u16(args, "pop_ttl", 120)?;
    let capacity = arg_usize(args, "capacity", 1024)?;
    let domain_psk = arg(args, "psk").map(read_hex32).transpose()?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock".to_string())?
        .as_secs();
    let gateway_pub = gateway.leaf().fields.static_x25519_pub;
    let trust = snapshot.trust(&gateway_pub).map_err(|e| format!("trust snapshot: {e}"))?;
    let fields = trust.crl.fresh(now).map_err(|e| format!("CRL refused: {e:?}"))?.fields();
    let limits = PolicyLimits {
        image_bytes: 1 << 20,
        referenced_bytes: 2 << 20,
        sets: GROUP_LIMITS,
    };
    let expected_publication = r9_identity_store::Checkpoint {
        pins: PinHistory { count: 1, digest: pin_history(&pin) },
        pair: None,
        crl: CrlFloor { signer: pin, fields, digest: blake3_hash(&crl_bytes), published_unix },
    };
    let publication = if publication_dir.exists() {
        Store::open(&publication_dir, &[pin], limits, expected_publication)
            .map_err(|e| format!("publication store: {e:?}"))?
    } else {
        Store::create(
            &publication_dir,
            pin,
            limits,
            Publication { crl: &crl_bytes, published_unix },
            now,
        )
        .map_err(|e| format!("publication store: {e:?}"))?
    };

    let issuer_id = IssuerId {
        domain: pin.domain.0,
        issuer_id: *pin.key.issuer_id.as_bytes(),
    };
    let binding = Binding { kid: ca_kid, public_key: ca_pub };
    ensure_ledger(&ledger_dir, issuer_id, binding)?;
    let witness_cp = ensure_ledger(&witness_dir, issuer_id, binding)?;
    let witness =
        LedgerWitness::open(&witness_dir, witness_cp).map_err(|e| format!("{e:?}"))?;

    let create = !owner_dir.exists();
    let service = EnrollmentService::new(ServiceConfig {
        trust_record,
        crl: crl_bytes,
        gateway,
        notify: pop_notify_key,
        domain_psk,
        tickets_dir: invites_dir,
        owner_dir,
        ticketbook_dir,
        publication,
        issuer: IssuerMaterial {
            ledger_root: ledger_dir,
            signer: pin.key,
            root_seed: seed,
            witness,
        },
        pop_ttl_secs: pop_ttl,
        lifetime_epochs: lifetime,
        capacity,
        create,
    })?;
    seed.fill(0);
    core::hint::black_box(&seed);
    pop_notify_key.fill(0);
    core::hint::black_box(&pop_notify_key);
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
