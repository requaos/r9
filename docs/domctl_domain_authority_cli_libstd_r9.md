# `domctl` Domain Authority CLI Utility (`sys/src/cmd/domctl`)

`domctl` is a zero-dependency, `#![forbid(unsafe_code)]` command-line utility built on `libstd_r9` (`std::env`, `std::fs`, `std::io`) alongside `r9`'s `crypto` and `ds` crates. It manages offline or online `9P2000.aead` mesh authentication domains without X.509/OpenSSL complexity, emitting ready-to-load `/mnt/factotum/ctl` key lines, 152-byte `.cert` files for `/n/dom/<dom>/peers/<node_id>.cert`, and signed `revoked.roar` CRL bundles.

---

## 1. CLI Subcommands & Operational Workflow

1. **Initialize a Domain Authority Root (`init-ca`):**
   Generates an Ed25519 root signing seed (`ca.key`), an optional 32-byte mesh domain pre-shared key (`dom.psk`), initializes `/n/dom/<dom>/peers/`, writes an initial empty `revoked.roar` (`crl_seq = 1`), and prints the `key proto=mesh_ca ...` trust anchor line for `/mnt/factotum/ctl`.
   ```sh
   domctl init-ca dom=prod.mesh kid=1 epoch=1 out=/n/dom/prod.mesh ca_key=/adm/keys/prod.ca
   ```

2. **Generate a Node or User X25519 Keypair (`gen-node`):**
   Pulls 32 bytes from `/dev/random`, derives the X25519 public key and 16-byte `NodeId`, writes the secret seed, and outputs the public key for `issue-cert`.
   ```sh
   domctl gen-node out=/adm/keys/node01.x25519
   ```

3. **Sign & Publish a 152-Byte `MeshCert` (`issue-cert`):**
   Signs a `MeshCert` binding `static_x25519_pub` to `(dom, serial, uid, groups, valid_from..expires)`, writes `/n/dom/<dom>/peers/<node_id>.cert` (152 bytes exact), and optionally emits the full `factotum` `ctl` configuration line (`!priv=`, `!psk=`, `cert=<304-hex>`).
   ```sh
   domctl issue-cert dom=prod.mesh ca_key=/adm/keys/prod.ca kid=1 \
     pub=<64-hex> serial=42 uid=1001 groups=0x0003 from=1 expires=500 \
     role=node,user out_dir=/n/dom/prod.mesh/peers
   ```

4. **Pack & Sign a `RoaringBitmap` CRL Bundle (`pack-crl`):**
   Reads comma-separated or file-listed revoked `serial_id`s and `principal_uid`s, monotonically increments `crl_seq` above any existing `revoked.roar` file (preventing accidental rollback), packs both sets via `ds`'s `RoaringBitmap` serializer, computes `BLAKE3(serials_roar || uids_roar)`, signs the 144-byte `SignedCrlHeader`, and atomically writes `/n/dom/<dom>/revoked.roar` (triggering `Tlease_revoke` across subscribed `QTLEASED` exporters).
   ```sh
   domctl pack-crl dom=prod.mesh ca_key=/adm/keys/prod.ca kid=1 \
     min_epoch=2 serials=17,42 uids=1009 out=/n/dom/prod.mesh/revoked.roar
   ```

5. **Inspect & Verify Certificates or CRLs (`inspect`):**
   Verifies Ed25519 signatures and dumps human-readable fields from any `.cert` or `revoked.roar` file.
   ```sh
   domctl inspect file=/n/dom/prod.mesh/peers/<node_id>.cert ca_pub=<64-hex> dom=prod.mesh
   ```

---

## 2. Build Integration (`xtask`)

Register `domctl` right beside `factotum` and `rhello` so both primary architectures build it natively against `libstd_r9`:

```sh
cargo xtask std --arch x86-64 --program domctl
cargo xtask std --arch aarch64 --program domctl
```

---

## 3. Complete Implementation (`sys/src/cmd/domctl/src/main.rs`)

```rust
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};

use crypto::cert::{
    hash_auth_domain, CertFlags, CrlChecker, Ed25519Signer, Ed25519Verifier, MeshCert,
    SignedCrlHeader, CRL_SIGN_DOMAIN, MESH_CERT_LEN, MESH_CERT_VERSION, SIGNED_CRL_HDR_LEN,
    SIGNED_CRL_MAGIC, SIGNED_CRL_VERSION,
};
use crypto::lane::{AeadPrimitives, ScrubBytes};
use crypto::noise_ik::{node_id_from_pubkey, Dh25519};

/// Serialization hook over `ds::roaring::RoaringBitmap`.
/// Adapts `domctl` to `ds/`'s exact container encoder/decoder without external crates.
pub trait RoaringCodec: Default {
    fn insert_u32(&mut self, val: u32);
    fn contains_u32(&self, val: u32) -> bool;
    fn serialize_vec(&self) -> Vec<u8>;
    fn deserialize_slice(bytes: &[u8]) -> Result<Self, &'static str>
    where
        Self: Sized;
    fn len_u64(&self) -> u64;
}

struct NoOpCrl {
    floor: u16,
}

impl CrlChecker for NoOpCrl {
    fn min_valid_epoch(&self) -> u16 { self.floor }
    fn is_serial_revoked(&self, _serial_id: u32) -> bool { false }
    fn is_principal_revoked(&self, _principal_uid: u32) -> bool { false }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        std::process::exit(1);
    }

    let crypto = crypto::DefaultAeadPrimitives;
    let dh = crypto::DefaultX25519;
    let ed = crypto::DefaultEd25519;

    let subcmd = args[0].as_str();
    let kv_args = &args[1..];

    let res = match subcmd {
        "init-ca" => cmd_init_ca::<_, _, ds::roaring::RoaringBitmap>(&crypto, &ed, kv_args),
        "gen-node" => cmd_gen_node(&crypto, &dh, kv_args),
        "issue-cert" => cmd_issue_cert(&crypto, &ed, kv_args),
        "pack-crl" => cmd_pack_crl::<_, _, ds::roaring::RoaringBitmap>(&crypto, &ed, kv_args),
        "inspect" => cmd_inspect::<_, _, ds::roaring::RoaringBitmap>(&crypto, &ed, kv_args),
        _ => Err("unknown subcommand"),
    };

    if let Err(e) = res {
        eprintln!("domctl {}: error: {}", subcmd, e);
        std::process::exit(1);
    }
}

fn print_usage() {
    eprintln!(
        "usage:
  domctl init-ca    dom=<name> kid=<u16> [epoch=<u16>] out=<dir> ca_key=<path>
  domctl gen-node   out=<keyfile> [dom=<name>] [user=<uname>]
  domctl issue-cert dom=<name> ca_key=<path> kid=<u16> pub=<64hex> serial=<u32>
                    [uid=<u32>] [groups=<u64>] [from=<u16>] [expires=<u16>]
                    [role=node,user] [out_dir=<peers_dir>] [priv_file=<path>] [psk_file=<path>]
  domctl pack-crl   dom=<name> ca_key=<path> kid=<u16> [seq=<u64>] [min_epoch=<u16>]
                    [serials=1,2,...] [uids=10,20,...] out=<revoked.roar>
  domctl inspect    file=<.cert|revoked.roar> dom=<name> ca_pub=<64hex>"
    );
}

/// 1. `domctl init-ca`: Generates Ed25519 authority root + domain PSK + initial CRL (`seq = 1`).
fn cmd_init_ca<C, E, R>(crypto: &C, ed: &E, args: &[String]) -> Result<(), &'static str>
where
    C: AeadPrimitives,
    E: Ed25519Signer,
    R: RoaringCodec,
{
    let dom = get_arg(args, "dom").ok_or("missing dom=")?;
    let kid = parse_u16(get_arg(args, "kid").unwrap_or("1"))?;
    let epoch = parse_u16(get_arg(args, "epoch").unwrap_or("1"))?.max(1);
    let out_dir = get_arg(args, "out").ok_or("missing out=")?;
    let ca_key_path = get_arg(args, "ca_key").ok_or("missing ca_key=")?;

    let ca_seed = ScrubBytes::new(read_dev_random()?);
    let psk = ScrubBytes::new(read_dev_random()?);
    let ca_pub = ed.pubkey_from_seed(ca_seed.expose());

    // Create `/n/dom/<dom>/peers` hierarchy
    let peers_dir = format!("{}/peers", out_dir);
    fs::create_dir_all(&peers_dir).map_err(|_| "failed to create domain peers directory")?;

    write_secret_hex_file(ca_key_path, ca_seed.expose())?;
    let psk_path = format!("{}/dom.psk", out_dir);
    write_secret_hex_file(&psk_path, psk.expose())?;

    // Emit initial empty signed `revoked.roar` at sequence 1
    let empty_roar = R::default().serialize_vec();
    let crl_bytes = build_signed_crl_bytes(
        crypto,
        ed,
        ca_seed.expose(),
        kid,
        dom,
        1,
        epoch,
        &empty_roar,
        &empty_roar,
    )?;
    let crl_path = format!("{}/revoked.roar", out_dir);
    write_atomic(&crl_path, &crl_bytes)?;

    println!("# Load this Domain Root trust anchor into every mesh node's /mnt/factotum/ctl:");
    println!(
        "key proto=mesh_ca dom={} kid={} epoch={} pub={}",
        dom,
        kid,
        epoch,
        hex_encode(&ca_pub)
    );
    println!("# Domain PSK written to {} (keep restricted to enrolled nodes)", psk_path);
    Ok(())
}

/// 2. `domctl gen-node`: Generates a static X25519 identity keypair and prints its NodeId.
fn cmd_gen_node<C: AeadPrimitives, D: Dh25519>(
    crypto: &C,
    dh: &D,
    args: &[String],
) -> Result<(), &'static str> {
    let out_path = get_arg(args, "out").ok_or("missing out=")?;
    let sk = ScrubBytes::new(read_dev_random()?);
    let pk = dh.pubkey_from_secret(sk.expose());
    let nid = node_id_from_pubkey(crypto, &pk);

    write_secret_hex_file(out_path, sk.expose())?;
    println!("node_id={}", hex_encode(&nid));
    println!("x25519_pub={}", hex_encode(&pk));
    Ok(())
}

/// 3. `domctl issue-cert`: Mints a 152-byte Ed25519 `MeshCert` and publishes `<node_id>.cert`.
fn cmd_issue_cert<C: AeadPrimitives, E: Ed25519Signer>(
    crypto: &C,
    ed: &E,
    args: &[String],
) -> Result<(), &'static str> {
    let dom = get_arg(args, "dom").ok_or("missing dom=")?;
    let ca_key_path = get_arg(args, "ca_key").ok_or("missing ca_key=")?;
    let kid = parse_u16(get_arg(args, "kid").unwrap_or("1"))?;
    let pub_hex = get_arg(args, "pub").ok_or("missing pub=<64hex>")?;
    let serial = parse_u32(get_arg(args, "serial").ok_or("missing serial=" )?)?;
    let uid = parse_u32(get_arg(args, "uid").unwrap_or("1"))?;
    let groups = parse_u64(get_arg(args, "groups").unwrap_or("0x1"))?;
    let valid_from = parse_u16(get_arg(args, "from").unwrap_or("1"))?;
    let expires = parse_u16(get_arg(args, "expires").unwrap_or("1000"))?;
    let role_str = get_arg(args, "role").unwrap_or("node");

    if expires < valid_from {
        return Err("expires epoch must be >= from epoch");
    }

    let ca_seed = read_secret_hex_file(ca_key_path)?;
    let static_pub = hex_decode::<32>(pub_hex).ok_or("invalid 64-char hex in pub=")?;
    let node_id = node_id_from_pubkey(crypto, &static_pub);
    let domain_hash = hash_auth_domain(crypto, dom);

    let mut flags = CertFlags::NONE;
    for tok in role_str.split(',') {
        match tok.trim() {
            "node" => flags |= CertFlags::NODE,
            "user" => flags |= CertFlags::USER,
            "authority" => flags |= CertFlags::AUTHORITY,
            _ => return Err("unknown role flag (expected node, user, or authority)"),
        }
    }

    let mut cert = MeshCert {
        version: MESH_CERT_VERSION,
        cert_flags: flags,
        valid_from_epoch_le: valid_from.to_le_bytes(),
        expires_epoch_le: expires.to_le_bytes(),
        issuer_key_id_le: kid.to_le_bytes(),
        serial_id_le: serial.to_le_bytes(),
        principal_uid_le: uid.to_le_bytes(),
        groups_mask_le: groups.to_le_bytes(),
        domain_hash,
        node_id,
        static_x25519_pub: static_pub,
        signature: [0u8; 64],
    };
    cert.sign_in_place(ed, ca_seed.expose());

    let raw_cert = cert.to_bytes();
    let node_hex = hex_encode(&node_id);

    if let Some(out_dir) = get_arg(args, "out_dir") {
        let cert_path = format!("{}/{}.cert", out_dir, node_hex);
        write_atomic(&cert_path, &raw_cert)?;
        eprintln!("wrote {} bytes -> {}", MESH_CERT_LEN, cert_path);
    }

    // If node's secret key & domain PSK paths are provided, emit a ready-to-use factotum ctl line
    if let Some(priv_path) = get_arg(args, "priv_file") {
        let sk = read_secret_hex_file(priv_path)?;
        let psk = if let Some(psk_path) = get_arg(args, "psk_file") {
            read_secret_hex_file(psk_path)?
        } else {
            ScrubBytes::new([0u8; 32])
        };
        let uname = get_arg(args, "user").unwrap_or("glenda");
        println!(
            "key proto=noise_ik dom={} user={} !priv={} !psk={} cert={}",
            dom,
            uname,
            hex_encode(sk.expose()),
            hex_encode(psk.expose()),
            hex_encode(&raw_cert)
        );
    } else {
        println!("node={} serial={} cert={}", node_hex, serial, hex_encode(&raw_cert));
    }
    Ok(())
}

/// 4. `domctl pack-crl`: Encodes revoked serials & UIDs into RoaringBitmaps and signs `revoked.roar`.
fn cmd_pack_crl<C, E, R>(crypto: &C, ed: &E, args: &[String]) -> Result<(), &'static str>
where
    C: AeadPrimitives,
    E: Ed25519Signer,
    R: RoaringCodec,
{
    let dom = get_arg(args, "dom").ok_or("missing dom=")?;
    let ca_key_path = get_arg(args, "ca_key").ok_or("missing ca_key=")?;
    let kid = parse_u16(get_arg(args, "kid").unwrap_or("1"))?;
    let out_path = get_arg(args, "out").ok_or("missing out=")?;

    // Auto-increment `crl_seq` and preserve existing revocations if `out_path` already exists
    let (mut serials_bm, mut uids_bm, prev_seq, prev_floor) =
        if let Ok(existing) = fs::read(out_path) {
            if existing.len() >= SIGNED_CRL_HDR_LEN && existing[0..4] == SIGNED_CRL_MAGIC {
                let old_seq = u64::from_le_bytes([
                    existing[8], existing[9], existing[10], existing[11],
                    existing[12], existing[13], existing[14], existing[15],
                ]);
                let old_floor = u16::from_le_bytes([existing[16], existing[17]]);
                let s_len = u32::from_le_bytes([
                    existing[40], existing[41], existing[42], existing[43],
                ]) as usize;
                let u_len = u32::from_le_bytes([
                    existing[44], existing[45], existing[46], existing[47],
                ]) as usize;
                if existing.len() == SIGNED_CRL_HDR_LEN + s_len + u_len {
                    let s_bm = R::deserialize_slice(&existing[SIGNED_CRL_HDR_LEN..SIGNED_CRL_HDR_LEN + s_len])?;
                    let u_bm = R::deserialize_slice(&existing[SIGNED_CRL_HDR_LEN + s_len..])?;
                    (s_bm, u_bm, old_seq, old_floor)
                } else {
                    (R::default(), R::default(), 0, 1)
                }
            } else {
                (R::default(), R::default(), 0, 1)
            }
        } else {
            (R::default(), R::default(), 0, 1)
        };

    let next_seq = match get_arg(args, "seq") {
        Some(s) => {
            let explicit = parse_u64(s)?;
            if explicit <= prev_seq {
                return Err("explicit seq= must be strictly greater than existing crl_seq");
            }
            explicit
        }
        None => prev_seq.checked_add(1).ok_or("crl_seq overflow")?,
    };

    let min_epoch = match get_arg(args, "min_epoch") {
        Some(e) => parse_u16(e)?.max(prev_floor),
        None => prev_floor,
    };

    if let Some(s_list) = get_arg(args, "serials") {
        for item in s_list.split(',').filter(|s| !s.is_empty()) {
            serials_bm.insert_u32(parse_u32(item.trim())?);
        }
    }
    if let Some(u_list) = get_arg(args, "uids") {
        for item in u_list.split(',').filter(|s| !s.is_empty()) {
            uids_bm.insert_u32(parse_u32(item.trim())?);
        }
    }

    let serials_bytes = serials_bm.serialize_vec();
    let uids_bytes = uids_bm.serialize_vec();
    let ca_seed = read_secret_hex_file(ca_key_path)?;

    let bundle = build_signed_crl_bytes(
        crypto,
        ed,
        ca_seed.expose(),
        kid,
        dom,
        next_seq,
        min_epoch,
        &serials_bytes,
        &uids_bytes,
    )?;

    write_atomic(out_path, &bundle)?;
    println!(
        "packed {} ({} bytes): crl_seq={} min_epoch={} revoked_serials={} revoked_uids={}",
        out_path,
        bundle.len(),
        next_seq,
        min_epoch,
        serials_bm.len_u64(),
        uids_bm.len_u64()
    );
    Ok(())
}

/// 5. `domctl inspect`: Authenticates and prints `.cert` or `revoked.roar` artifacts.
fn cmd_inspect<C, V, R>(crypto: &C, ed: &V, args: &[String]) -> Result<(), &'static str>
where
    C: AeadPrimitives,
    V: Ed25519Verifier,
    R: RoaringCodec,
{
    let path = get_arg(args, "file").ok_or("missing file=")?;
    let dom = get_arg(args, "dom").ok_or("missing dom=")?;
    let ca_pub_hex = get_arg(args, "ca_pub").ok_or("missing ca_pub=<64hex>")?;
    let ca_pub = hex_decode::<32>(ca_pub_hex).ok_or("invalid ca_pub hex")?;
    let expected_dom_hash = hash_auth_domain(crypto, dom);

    let raw = fs::read(path).map_err(|_| "cannot read target file")?;
    if raw.len() >= 4 && raw[0..4] == SIGNED_CRL_MAGIC {
        let (hdr, s_slice, u_slice) = SignedCrlHeader::decode_and_verify(
            crypto,
            ed,
            &raw,
            &expected_dom_hash,
            0,
            |_| Some(ca_pub),
        )
        .map_err(|_| "CRL signature or digest verification FAILED")?;

        let s_bm = R::deserialize_slice(s_slice)?;
        let u_bm = R::deserialize_slice(u_slice)?;
        println!("VALID SignedCrlHeader (dom={})", dom);
        println!("  issuer_kid:       {}", hdr.issuer_key_id());
        println!("  crl_seq:          {}", hdr.crl_seq());
        println!("  min_valid_epoch:  {}", hdr.min_valid_epoch());
        println!("  revoked_serials:  {} entries ({} bytes)", s_bm.len_u64(), s_slice.len());
        println!("  revoked_uids:     {} entries ({} bytes)", u_bm.len_u64(), u_slice.len());
    } else if raw.len() == MESH_CERT_LEN {
        let cert = MeshCert::from_bytes(&raw).map_err(|_| "malformed MeshCert")?;
        let dummy_crl = NoOpCrl { floor: cert.valid_from_epoch() };
        cert.verify(
            crypto,
            ed,
            &dummy_crl,
            &expected_dom_hash,
            &ca_pub,
            CertFlags::NONE,
            cert.valid_from_epoch(),
            None,
        )
        .map_err(|_| "MeshCert Ed25519 verification FAILED")?;

        println!("VALID MeshCert (dom={})", dom);
        println!("  node_id:          {}", hex_encode(&cert.node_id));
        println!("  x25519_pub:       {}", hex_encode(&cert.static_x25519_pub));
        println!("  serial_id:        {}", cert.serial_id());
        println!("  principal_uid:    {}", cert.principal_uid());
        println!("  groups_mask:      0x{:016x}", cert.groups_mask());
        println!("  issuer_kid:       {}", cert.issuer_key_id());
        println!("  epochs:           {}..={}", cert.valid_from_epoch(), cert.expires_epoch());
        println!("  role_flags:       0x{:02x}", cert.cert_flags);
    } else {
        return Err("unrecognized file format (expected 152B .cert or R9CR revoked.roar)");
    }
    Ok(())
}

// --- Helpers ---

#[allow(clippy::too_many_arguments)]
fn build_signed_crl_bytes<C: AeadPrimitives, E: Ed25519Signer>(
    crypto: &C,
    ed: &E,
    ca_seed: &[u8; 32],
    kid: u16,
    dom: &str,
    crl_seq: u64,
    min_valid_epoch: u16,
    serials_roar: &[u8],
    uids_roar: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let domain_hash = hash_auth_domain(crypto, dom);
    let body_blake3 = crypto.unkeyed_blake3_pair(serials_roar, uids_roar);

    let mut hdr = SignedCrlHeader {
        magic: SIGNED_CRL_MAGIC,
        version: SIGNED_CRL_VERSION,
        flags: 0,
        issuer_key_id_le: kid.to_le_bytes(),
        crl_seq_le: crl_seq.to_le_bytes(),
        min_valid_epoch_le: min_valid_epoch.to_le_bytes(),
        reserved: [0u8; 6],
        domain_hash,
        serials_roar_len_le: (serials_roar.len() as u32).to_le_bytes(),
        uids_roar_len_le: (uids_roar.len() as u32).to_le_bytes(),
        body_blake3,
        signature: [0u8; 64],
    };
    let tbs = hdr.tbs_bytes();
    hdr.signature = ed.sign(ca_seed, CRL_SIGN_DOMAIN, &tbs);

    let mut out = Vec::with_capacity(SIGNED_CRL_HDR_LEN + serials_roar.len() + uids_roar.len());
    out.extend_from_slice(&hdr.to_bytes());
    out.extend_from_slice(serials_roar);
    out.extend_from_slice(uids_roar);
    Ok(out)
}

fn read_dev_random() -> Result<[u8; 32], &'static str> {
    let mut f = File::open("/dev/random").map_err(|_| "cannot open /dev/random")?;
    let mut out = [0u8; 32];
    f.read_exact(&mut out).map_err(|_| "short read on /dev/random")?;
    Ok(out)
}

fn write_secret_hex_file(path: &str, secret: &[u8; 32]) -> Result<(), &'static str> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|_| "cannot create secret key file")?;
    let hex = ScrubBytes::new(hex_encode_32_fixed(secret));
    f.write_all(hex.expose()).map_err(|_| "failed writing secret key file")?;
    f.write_all(b"\n").map_err(|_| "failed writing newline")?;
    Ok(())
}

fn read_secret_hex_file(path: &str) -> Result<ScrubBytes<32>, &'static str> {
    let raw = fs::read_to_string(path).map_err(|_| "cannot read secret key file")?;
    let trimmed = raw.trim();
    let decoded = hex_decode::<32>(trimmed).ok_or("secret file does not contain 64 hex chars")?;
    Ok(ScrubBytes::new(decoded))
}

/// Writes via a sibling `.tmp` file + rename so `exportfs` readers never observe torn `.cert`
/// or `revoked.roar` files during live updates.
fn write_atomic(path: &str, data: &[u8]) -> Result<(), &'static str> {
    let tmp = format!("{}.tmp", path);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|_| "cannot create temp file")?;
        f.write_all(data).map_err(|_| "write failed on temp file")?;
    }
    fs::rename(&tmp, path).map_err(|_| "atomic rename failed")
}

fn get_arg<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    for a in args {
        if let Some((k, v)) = a.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn parse_u16(s: &str) -> Result<u16, &'static str> {
    s.parse::<u16>().map_err(|_| "invalid u16 argument")
}

fn parse_u32(s: &str) -> Result<u32, &'static str> {
    if let Some(hex) = s.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).map_err(|_| "invalid hex u32")
    } else {
        s.parse::<u32>().map_err(|_| "invalid u32 argument")
    }
}

fn parse_u64(s: &str) -> Result<u64, &'static str> {
    if let Some(hex) = s.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).map_err(|_| "invalid hex u64")
    } else {
        s.parse::<u64>().map_err(|_| "invalid u64 argument")
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn hex_encode_32_fixed(bytes: &[u8; 32]) -> [u8; 64] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, &b) in bytes.iter().enumerate() {
        out[2 * i] = HEX[(b >> 4) as usize];
        out[2 * i + 1] = HEX[(b & 0x0f) as usize];
    }
    out
}

fn hex_decode<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 {
        return None;
    }
    let b = s.as_bytes();
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = nibble(b[2 * i])?;
        let lo = nibble(b[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

const fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
```