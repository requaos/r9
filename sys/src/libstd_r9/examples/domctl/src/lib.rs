//! `domctl` — the Domain Authority CLI's pure core (see
//! `docs/domctl_domain_authority_cli_libstd_r9.md`).
//!
//! Five operations build the mesh PKI offline: `init-ca` writes an Ed25519
//! authority seed and the initial empty `revoked.roar`; `gen-node` derives an
//! X25519 node identity; `issue-cert` signs a 152-byte `MeshCert`;
//! `pack-crl` increments the CRL sequence and signs a 144-byte header plus
//! the two array-only Roaring bodies; `inspect` verifies either file.
//!
//! The core is portable `std`, `#![forbid(unsafe_code)]`, and has no
//! crates.io dependency: only `crypto` and the standard library.

#![forbid(unsafe_code)]

pub mod rbac_cmd;
pub mod rbac_compile;
pub mod rbac_cst;
pub mod rbac_wire;

use std::fs;
use std::path::Path;

pub mod invite;
pub mod qr_iso18004;
pub mod render_draw;
pub mod render_utf8;

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, RoaringCrl, RoaringSet,
    SIGNED_CRL_HDR_LEN, SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

/// One parsed `key=value` command-line argument.
pub fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(&format!("{name}=")))
}

/// Parse a `u16` argument with a default.
pub fn arg_u16(args: &[String], name: &str, default: u16) -> Result<u16, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("{name}: not a u16")),
    }
}

/// Parse a `u32` argument.
pub fn arg_u32(args: &[String], name: &str) -> Result<u32, String> {
    arg(args, name)
        .ok_or_else(|| format!("missing {name}="))?
        .parse()
        .map_err(|_| format!("{name}: not a u32"))
}

/// Parse a `u64` argument with a default.
pub fn arg_u64(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("{name}: not a u64")),
    }
}

/// Parse `0x`-prefixed or decimal `u64`.
pub fn parse_number(s: &str) -> Result<u64, String> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| format!("{s}: not a number"))
    } else {
        s.parse().map_err(|_| format!("{s}: not a number"))
    }
}

/// Hex encoding.
pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hex decoding.
pub fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad hex: {s}"))?);
    }
    Ok(out)
}

/// A 32-byte hex value.
pub fn hex32(s: &str) -> Result<[u8; 32], String> {
    hex_decode(s)?.try_into().map_err(|_| format!("expected 32 bytes: {s}"))
}

/// The role mask from `role=node,user,authority`.
pub fn role_mask(role: Option<&str>) -> u8 {
    let mut mask = 0;
    for part in role.unwrap_or("node").split(',') {
        match part.trim() {
            "node" => mask |= CertFlags::NODE,
            "user" => mask |= CertFlags::USER,
            "authority" => mask |= CertFlags::AUTHORITY,
            _ => {}
        }
    }
    if mask == 0 { CertFlags::NODE } else { mask }
}

/// Build the authority's `ctl` trust-anchor line.
pub fn ca_ctl_line(dom: &str, kid: u16, epoch: u16, ca_pub: &[u8; 32]) -> String {
    format!("key proto=mesh_ca dom={dom} kid={kid} epoch={epoch} pub={}", hex_encode(ca_pub))
}

/// Build a node's `ctl` line from its certificate and private seed.
pub fn node_ctl_line(dom: &str, private_seed: &[u8; 32], cert: &MeshCert) -> String {
    format!(
        "key proto=mesh_id dom={dom} role=client !priv={} cert={}",
        hex_encode(private_seed),
        hex_encode(&cert.to_bytes())
    )
}

/// The empty CRL bytes at `seq`, publishing `min_epoch` as the current epoch.
pub fn empty_crl(ca_seed: &[u8; 32], dom: &str, kid: u16, seq: u64, min_epoch: u16) -> Vec<u8> {
    pack_crl_at(ca_seed, dom, kid, seq, min_epoch, min_epoch, &[], &[])
}

/// `init-ca`: write the CA seed, the domain PSK and an empty CRL at seq 1.
///
/// Returns the trust-anchor `ctl` line.
pub fn init_ca(
    out_dir: &Path,
    dom: &str,
    kid: u16,
    epoch: u16,
    ca_seed: &[u8; 32],
    psk: &[u8; 32],
) -> Result<String, String> {
    let peers = out_dir.join("peers");
    fs::create_dir_all(&peers).map_err(|e| format!("{}: {e}", peers.display()))?;
    fs::write(out_dir.join("ca.key"), format!("{}\n", hex_encode(ca_seed)))
        .map_err(|e| format!("ca.key: {e}"))?;
    fs::write(out_dir.join("dom.psk"), format!("{}\n", hex_encode(psk)))
        .map_err(|e| format!("dom.psk: {e}"))?;
    let crl = empty_crl(ca_seed, dom, kid, 1, epoch.max(1));
    write_atomic(&out_dir.join("revoked.roar"), &crl)?;
    let ca_pub = DalekEd25519.pubkey_from_seed(ca_seed);
    Ok(ca_ctl_line(dom, kid, epoch.max(1), &ca_pub))
}

/// `gen-node`: the X25519 public key and NodeId for a seed.
pub fn gen_node(seed: &[u8; 32]) -> ([u8; 32], [u8; 16]) {
    let public = X25519.pubkey_from_secret(seed);
    (public, node_id_from_pubkey(&public))
}

/// `issue-cert`: build and sign a `MeshCert`.
#[allow(clippy::too_many_arguments)]
pub fn issue_cert(
    ca_seed: &[u8; 32],
    dom: &str,
    kid: u16,
    public: &[u8; 32],
    serial: u32,
    uid: u32,
    groups: u64,
    from: u16,
    expires: u16,
    role: u8,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = role;
    cert.valid_from_epoch_le = from.to_le_bytes();
    cert.expires_epoch_le = expires.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = node_id_from_pubkey(public);
    cert.static_x25519_pub = *public;
    cert.sign_in_place(&DalekEd25519, ca_seed);
    cert
}

/// `pack-crl`: sign the two Roaring bodies at `seq`, with no current epoch.
pub fn pack_crl(
    ca_seed: &[u8; 32],
    dom: &str,
    kid: u16,
    seq: u64,
    min_epoch: u16,
    serials: &[u32],
    uids: &[u32],
) -> Vec<u8> {
    pack_crl_at(ca_seed, dom, kid, seq, min_epoch, 0, serials, uids)
}

/// `pack-crl epoch=`: the CRL that publishes the domain's current epoch
/// (1 epoch = 1 day; the authority re-signs at least once an epoch).
#[allow(clippy::too_many_arguments)]
pub fn pack_crl_at(
    ca_seed: &[u8; 32],
    dom: &str,
    kid: u16,
    seq: u64,
    min_epoch: u16,
    epoch: u16,
    serials: &[u32],
    uids: &[u32],
) -> Vec<u8> {
    let serials_bytes = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let uids_bytes = RoaringSet::from_values(uids.iter().copied()).to_bytes();
    let header = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        ca_seed,
        kid,
        seq,
        min_epoch,
        epoch,
        &hash_auth_domain(dom),
        &serials_bytes,
        &uids_bytes,
    );
    let mut out = header.to_bytes().to_vec();
    out.extend_from_slice(&serials_bytes);
    out.extend_from_slice(&uids_bytes);
    out
}

/// The next CRL sequence above an existing file (0 when absent).
pub fn next_crl_seq(path: &Path) -> u64 {
    let Ok(raw) = fs::read(path) else {
        return 0;
    };
    if raw.len() < SIGNED_CRL_HDR_LEN || raw[0..4] != *b"R9CR" {
        return 0;
    }
    let mut seq = [0u8; 8];
    seq.copy_from_slice(&raw[8..16]);
    u64::from_le_bytes(seq).saturating_add(1)
}

/// The current epoch an existing CRL file publishes (0 when absent).
pub fn crl_epoch(path: &Path) -> u16 {
    match fs::read(path) {
        Ok(raw) if raw.len() >= SIGNED_CRL_HDR_LEN && raw[0..4] == *b"R9CR" => {
            u16::from_le_bytes([raw[18], raw[19]])
        }
        _ => 0,
    }
}

/// Atomically write `bytes` to `path` through a sibling temp file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

/// `inspect`: verify a certificate and return its fields.
pub fn inspect_cert(raw: &[u8], ca_pub: &[u8; 32], dom: &str) -> Result<String, String> {
    let cert = MeshCert::from_bytes(raw).map_err(|e| format!("{e:?}"))?;
    let crl = RoaringCrl::default();
    cert.verify(
        &DalekEd25519,
        &crl,
        &hash_auth_domain(dom),
        ca_pub,
        CertFlags::NODE,
        cert.valid_from_epoch(),
        None,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(format!(
        "cert dom={dom} serial={} uid={} groups=0x{:016x} flags=0x{:02x} epochs={}..{} node={} x25519={}",
        cert.serial_id(),
        cert.principal_uid(),
        cert.groups_mask(),
        cert.cert_flags,
        cert.valid_from_epoch(),
        cert.expires_epoch(),
        hex_encode(&cert.node_id),
        hex_encode(&cert.static_x25519_pub),
    ))
}

/// `inspect`: verify a CRL and return its fields.
pub fn inspect_crl(raw: &[u8], ca_pub: &[u8; 32], dom: &str) -> Result<String, String> {
    let (header, serials, uids) =
        SignedCrlHeader::decode_and_verify(&DalekEd25519, raw, &hash_auth_domain(dom), 0, |_| {
            Some(*ca_pub)
        })
        .map_err(|e| format!("{e:?}"))?;
    let serials = RoaringSet::from_bytes(serials).map_err(|e| format!("{e:?}"))?;
    let uids = RoaringSet::from_bytes(uids).map_err(|e| format!("{e:?}"))?;
    Ok(format!(
        "crl dom={dom} seq={} epoch={} floor={} serials={} uids={}",
        header.crl_seq(),
        header.current_epoch(),
        header.min_valid_epoch(),
        serials.len(),
        uids.len()
    ))
}

/// Parse a comma-separated list of `u32`s.
pub fn parse_list(s: Option<&str>) -> Result<Vec<u32>, String> {
    match s {
        None | Some("") => Ok(Vec::new()),
        Some(s) => s
            .split(',')
            .map(|v| v.trim().parse::<u32>().map_err(|_| format!("{v}: not a u32")))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{CertFlags, DalekEd25519, Ed25519Signer};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("r9-domctl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn domctl_init_gen_issue_pack_inspect_round_trip() {
        let dir = scratch("e2e");
        let ca_seed = [0x11u8; 32];
        let psk = [0x22u8; 32];
        let line = init_ca(&dir, "d.example", 1, 1, &ca_seed, &psk).expect("init-ca");
        assert!(line.starts_with("key proto=mesh_ca dom=d.example kid=1 epoch=1 pub="));
        assert!(dir.join("ca.key").exists());
        assert!(dir.join("dom.psk").exists());
        assert!(dir.join("revoked.roar").exists());

        let (public, node) = gen_node(&[0x33u8; 32]);
        assert_eq!(node, node_id_from_pubkey(&public));
        let cert =
            issue_cert(&ca_seed, "d.example", 1, &public, 7, 1001, 0x0003, 1, 100, CertFlags::NODE);
        let authority = DalekEd25519.pubkey_from_seed(&ca_seed);
        let cert_text = inspect_cert(&cert.to_bytes(), &authority, "d.example").expect("cert");
        assert!(cert_text.contains("serial=7"));
        assert!(cert_text.contains("uid=1001"));
        assert!(cert_text.contains("epochs=1..100"));
        fs::write(dir.join("7.cert"), cert.to_bytes()).unwrap();

        let crl = pack_crl(&ca_seed, "d.example", 1, 2, 0, &[7], &[1001]);
        fs::write(dir.join("revoked.roar"), &crl).unwrap();
        let crl_text = inspect_crl(&crl, &authority, "d.example").expect("crl");
        assert!(crl_text.contains("seq=2"));
        assert!(crl_text.contains("serials=1"));
        assert!(crl_text.contains("uids=1"));
        assert_eq!(next_crl_seq(&dir.join("revoked.roar")), 3);
        assert_eq!(crl_epoch(&dir.join("revoked.roar")), 0);
        let dated = pack_crl_at(&ca_seed, "d.example", 1, 3, 0, 412, &[7], &[]);
        assert!(inspect_crl(&dated, &authority, "d.example").unwrap().contains("epoch=412"));
        fs::write(dir.join("revoked.roar"), &dated).unwrap();
        assert_eq!(crl_epoch(&dir.join("revoked.roar")), 412);

        // A tampered body is refused by the digest.
        let mut tampered = crl.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(inspect_crl(&tampered, &authority, "d.example").is_err());
        // A certificate from another authority is refused.
        assert!(inspect_cert(&cert.to_bytes(), &[0x44u8; 32], "d.example").is_err());
    }

    #[test]
    fn domctl_role_mask_and_list_parsing() {
        assert_eq!(role_mask(Some("node,user")), CertFlags::NODE | CertFlags::USER);
        assert_eq!(role_mask(None), CertFlags::NODE);
        assert_eq!(parse_list(Some("1, 2,3")).unwrap(), vec![1, 2, 3]);
        assert!(parse_list(Some("x")).is_err());
    }
}
