//! Host-side canonical discovery gate fixture provisioner.
//!
//! Generates a canonical authority, complete leaf credentials, fresh
//! `R9CRL\0\0\0` lists, full-width descriptors, and golden `MeshBeacon` frames
//! for the two-guest discovery gate. This writes canonical artifacts only;
//! Factotum still owns live node keygen/pending install and protected-profile
//! provisioning.

use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;

use crypto::beacon::MeshBeacon;
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};

const DOM_DEFAULT: &str = "mesh";
const KID: u16 = 1;
const EPOCH: u16 = 1;

fn random32() -> Result<[u8; 32], String> {
    for path in ["/dev/urandom", "#c/urandom"] {
        if let Ok(mut file) = fs::File::open(path) {
            let mut out = [0u8; 32];
            if file.read_exact(&mut out).is_ok() {
                if out == [0; 32] {
                    continue;
                }
                return Ok(out);
            }
        }
    }
    Err("no random source".to_string())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn group_set(ids: &[u64]) -> crypto::beacon::IdSet64 {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        crypto::beacon::IdSet64::new()
    } else {
        crypto::beacon::IdSet64::from_sorted_unique(&sorted).unwrap()
    }
}

fn build_credential(
    domain: Domain,
    issuer_id: IssuerId,
    serial: u64,
    subject: Subject,
    static_seed: &[u8; 32],
    beacon_seed: &[u8; 32],
    groups: &crypto::beacon::IdSet64,
    ca_seed: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id,
            serial: Serial::new(serial).map_err(|_| "zero serial")?,
        },
        issuer_kid: KeyId::new(KID).map_err(|_| "zero kid")?,
        valid_from: EPOCH,
        expires: u16::MAX,
        static_x25519_pub: X25519.pubkey_from_secret(static_seed),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(beacon_seed),
        subject,
    };
    let leaf = BundledCertificate::sign(fields, groups, ca_seed)
        .map_err(|e| format!("sign credential: {e:?}"))?;
    ParsedCredential::new(leaf, None)
        .map_err(|e| format!("parse credential: {e:?}"))?
        .to_bytes()
        .map_err(|e| format!("encode credential: {e:?}"))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn provision(out: &Path, domain_name: &str, gids: &[u64]) -> Result<(), String> {
    let domain = Domain::from_name(domain_name);
    let ca_seed = random32()?;
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    let mut issuer_bytes = [0u8; 16];
    let random_issuer = random32()?;
    issuer_bytes.copy_from_slice(&random_issuer[..16]);
    if issuer_bytes == [0; 16] {
        issuer_bytes[0] = 1;
    }
    let issuer_id = IssuerId::new(issuer_bytes).map_err(|_| "zero issuer")?;
    let pin_key = AuthorityKey {
        issuer_id,
        kid: KeyId::new(KID).map_err(|_| "zero kid")?,
        ed25519_pub: ca_pub,
    };
    let psk = random32()?;
    let groups = group_set(gids);
    let req_groups = {
        let len = groups.encoded_len().map_err(|e| format!("req_groups: {e:?}"))?;
        let mut frame = vec![0u8; len];
        groups.encode_into(&mut frame).map_err(|e| format!("req_groups: {e:?}"))?;
        frame
    };

    let a_static = random32()?;
    let a_sign = random32()?;
    let b_static = random32()?;
    let b_sign = random32()?;
    let a_pub = X25519.pubkey_from_secret(&a_static);
    let b_pub = X25519.pubkey_from_secret(&b_static);
    let a_node = crypto::mac::node_id_from_pubkey(&a_pub);
    let b_node = crypto::mac::node_id_from_pubkey(&b_pub);
    let a_serial = 1u64;
    let b_serial = 2u64;
    let a_cred = build_credential(
        domain,
        issuer_id,
        a_serial,
        Subject::Node,
        &a_static,
        &a_sign,
        &groups,
        &ca_seed,
    )?;
    let b_uid = Uid::new(2000).map_err(|_| "zero uid")?;
    let b_cred = build_credential(
        domain,
        issuer_id,
        b_serial,
        Subject::User(b_uid),
        &b_static,
        &b_sign,
        &groups,
        &ca_seed,
    )?;

    let fields = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: EPOCH };
    let initial = fields
        .sign(&crypto::identity::RootPin { domain, key: pin_key }, &group_set(&[]), &[], &ca_seed)
        .map_err(|e| format!("initial CRL: {e:?}"))?;
    let revoked_fields = CrlFields { seq: 2, min_valid_epoch: 1, current_epoch: EPOCH };
    let revoked_serial = group_set(&[a_serial]);
    let revoked = revoked_fields
        .sign(
            &crypto::identity::RootPin { domain, key: pin_key },
            &group_set(&[]),
            &[(issuer_id, &revoked_serial)],
            &ca_seed,
        )
        .map_err(|e| format!("revoked CRL: {e:?}"))?;

    write(&out.join("ca.key"), format!("{}\n", hex(&ca_seed)).as_bytes())?;
    write(&out.join("ca.pub"), format!("{}\n", hex(&ca_pub)).as_bytes())?;
    write(&out.join("issuer"), format!("{}\n", issuer_id).as_bytes())?;
    write(&out.join("dom.psk"), format!("{}\n", hex(&psk)).as_bytes())?;
    let ca_line = format!(
        "key proto=mesh_ca dom={domain_name} issuer={issuer_id} kid={KID} epoch={EPOCH} pub={}",
        hex(&ca_pub)
    );
    write(&out.join("ca.line"), format!("{ca_line}\n").as_bytes())?;
    write(&out.join("revoked.roar"), &initial)?;
    write(&out.join("revoked-revoked.roar"), &revoked)?;

    write(&out.join("a.x25519"), format!("{}\n", hex(&a_static)).as_bytes())?;
    write(&out.join("a.ed25519"), format!("{}\n", hex(&a_sign)).as_bytes())?;
    write(&out.join("b.x25519"), format!("{}\n", hex(&b_static)).as_bytes())?;
    write(&out.join("b.ed25519"), format!("{}\n", hex(&b_sign)).as_bytes())?;
    write(&out.join("a.pub"), format!("{}\n", hex(&a_pub)).as_bytes())?;
    write(&out.join("b.pub"), format!("{}\n", hex(&b_pub)).as_bytes())?;
    write(
        &out.join("a.sign"),
        format!("{}\n", hex(&DalekEd25519.pubkey_from_seed(&a_sign))).as_bytes(),
    )?;
    write(
        &out.join("b.sign"),
        format!("{}\n", hex(&DalekEd25519.pubkey_from_seed(&b_sign))).as_bytes(),
    )?;
    write(&out.join("a.node"), format!("{}\n", hex(&a_node)).as_bytes())?;
    write(&out.join("b.node"), format!("{}\n", hex(&b_node)).as_bytes())?;
    write(&out.join("a.cred"), &a_cred)?;
    write(&out.join("b.cred"), &b_cred)?;
    write(&out.join("a.cred.hex"), format!("{}\n", hex(&a_cred)).as_bytes())?;
    write(&out.join("b.cred.hex"), format!("{}\n", hex(&b_cred)).as_bytes())?;
    write(&out.join("req_groups.hex"), format!("{}\n", hex(&req_groups)).as_bytes())?;

    let a_install = format!(
        "key proto=mesh_id dom={domain_name} role=server issuer={issuer_id} serial={a_serial} cred={} !priv={} !sign={}",
        hex(&a_cred),
        hex(&a_static),
        hex(&a_sign)
    );
    let b_install = format!(
        "key proto=mesh_id dom={domain_name} role=client uid={b_uid} issuer={issuer_id} serial={b_serial} cred={} !priv={} !sign={}",
        hex(&b_cred),
        hex(&b_static),
        hex(&b_sign)
    );
    let crl_line =
        format!("key proto=mesh_crl dom={domain_name} path=/n/dom/{domain_name}/revoked.roar");
    write(&out.join("a.feed"), format!("{ca_line}\n{crl_line}\n{a_install}\n").as_bytes())?;
    write(&out.join("b.feed"), format!("{ca_line}\n{crl_line}\n{b_install}\n").as_bytes())?;

    let descriptor = |node: &[u8; 16], serial: u64, arch: &str| {
        format!(
            "node={}\ndomain={}\nissuer={}\nserial={serial}\nreq_groups={}\narch={arch}\nram_free_mb=2048\nvenus=1\nvm=1\n",
            hex(node),
            hex(&domain.0),
            issuer_id,
            hex(&req_groups),
        )
    };
    let a_desc = descriptor(&a_node, a_serial, "x86_64");
    let b_desc = descriptor(&b_node, b_serial, "x86_64");
    write(&out.join("discovery").join(hex(&a_node)), a_desc.as_bytes())?;
    write(&out.join("discovery").join(hex(&b_node)), b_desc.as_bytes())?;
    write(
        &out.join("srv").join(format!("{}_cpu_mig.status", hex(&a_node))),
        b"healthy latency_ms=8\n",
    )?;
    write(
        &out.join("srv").join(format!("{}_cpu_mig.status", hex(&b_node))),
        b"healthy latency_ms=12\n",
    )?;

    let mut res_class = [0u8; 16];
    res_class[..3].copy_from_slice(b"gpu");
    let mut res_instance = [0u8; 16];
    res_instance[..7].copy_from_slice(b"compute");
    let mut net_addr = [0u8; 16];
    net_addr[10] = 0xff;
    net_addr[11] = 0xff;
    net_addr[12..16].copy_from_slice(&[169, 254, 9, 1]);
    let mut beacon = MeshBeacon {
        magic: *b"R9BEACON",
        epoch: 1,
        nonce: 1,
        node_id: a_node,
        domain_hash: domain.0,
        res_class,
        res_instance,
        issuer_id: issuer_bytes,
        serial: a_serial,
        hop_limit: 4,
        addr_family: 4,
        port: 564,
        net_addr,
        frame_bytes: 0,
        reserved: [0; 6],
        req_groups: groups,
        signature: [0; 64],
    };
    beacon.sign(&a_sign).map_err(|e| format!("beacon sign: {e}"))?;
    let wire = beacon.encode_wire().map_err(|e| format!("beacon wire: {e}"))?;
    let tbs = beacon.encode_tbs().map_err(|e| format!("beacon tbs: {e}"))?;
    write(&out.join("golden-beacon.hex"), format!("{}\n", hex(&wire)).as_bytes())?;
    write(&out.join("golden-tbs.hex"), format!("{}\n", hex(&tbs)).as_bytes())?;
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [verb, out] if verb == "init" => provision(Path::new(out), DOM_DEFAULT, &[4]),
        [verb, out, domain] if verb == "init" => provision(Path::new(out), domain, &[4]),
        [verb, out, domain, gids] if verb == "init" => {
            let gids = gids
                .split(',')
                .filter(|part| !part.is_empty())
                .map(|part| part.parse::<u64>().map_err(|_| format!("bad gid {part}")))
                .collect::<Result<Vec<_>, _>>();
            match gids {
                Ok(gids) => provision(Path::new(out), domain, &gids),
                Err(e) => Err(e),
            }
        }
        _ => Err("usage: mesh_fixture init <dir> [domain [gid,gid...]]".to_string()),
    };
    if let Err(e) = result {
        eprintln!("mesh_fixture: {e}");
        std::process::exit(1);
    }
}
