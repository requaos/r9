#![forbid(unsafe_code)]

//! Key genesis on `install` (`install` -> bootstrap).
//!
//! Scenario 1A (`company-seed`): root `kid=1` and sub-authority `kid=2`
//! Ed25519 pairs (`CertFlags::AUTHORITY`), the node's X25519 identity, the
//! cluster `!psk`, the encrypted recovery bundle at
//! `/cfg/r9/root-kid1.recovery`, the primary and operator vaults sealed with
//! `commit_vault_record`, `rootCaPub` patched into `configuration.nix`, and
//! `/n/dom/<dom>/revoked.roar` started at `crl_seq = 1`.
//!
//! Scenario 1B (`standalone`): a personal `kid=1` CA and the full-stack
//! `0x07` (`NODE | USER | AUTHORITY`) `MeshCert`.
//!
//! Scenario 2 (`join`): the local X25519 and beacon Ed25519 pairs, the
//! invite read from `mesh.join.tokenFile` or `mesh.join.bundleFile`, the
//! `r9enroll://v1/...` invite parsed as `enroll` parses it, the returned
//! `R9EB1` bundle or offline certificates verified against
//! `mesh.join.rootCaPub`, and the vault sealed.
//!
//! All ctl lines are the grammar factotum actually accepts (pinned in
//! `factotum`'s tests): `mesh_ca` (`pub`), `mesh_peer` (`!psk`, `node`/`rs`),
//! `mesh_id` (`!priv`, `!sign`, `cert`, `subca`/`subca_pub`), `mesh_crl`.

use std::fs;
use std::path::{Path, PathBuf};

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
    SIGNED_CRL_HDR_LEN, RoaringCrl, RoaringSet, SignedCrlHeader, authority_binding_id,
    hash_auth_domain,
};
use crypto::mac::{Blake3, blake3_keyed};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use r9_nixcfg::schema::{AuthorityMode, EnrollmentMethod, NodeSpec, UnlockPolicy};
use r9_nixcfg::{NixValue, patch_nix_attr_lossless};
use zeroize::{Zeroize, Zeroizing};

use crate::nvram::{
    EntropySource, FileBlockStore, KdfParams, VaultKind, commit_vault_record,
    seal_vault_record_with_params, unseal_vault_record_with_params,
};

/// Where a genesis run reads and writes its files.  On a live system the
/// root is `/` and paths are absolute; host tests pass a temporary root.
#[derive(Clone, Debug)]
pub struct GenesisPaths {
    root_prefix: PathBuf,
}

impl GenesisPaths {
    pub fn for_root(root: &Path) -> Self {
        let root_prefix =
            if root == Path::new("/") { PathBuf::new() } else { root.to_path_buf() };
        Self { root_prefix }
    }

    pub fn root(&self) -> &Path {
        if self.root_prefix.as_os_str().is_empty() { Path::new("/") } else { &self.root_prefix }
    }

    pub fn resolve(&self, absolute: &str) -> PathBuf {
        if self.root_prefix.as_os_str().is_empty() {
            PathBuf::from(absolute)
        } else {
            self.root_prefix.join(absolute.trim_start_matches('/'))
        }
    }
}

/// The primary vault's unlock material: a hardware platform seed (sealed
/// under `PlatformSeed`) or a human passphrase (sealed under the config's
/// policy, passphrase or dual-operator).
pub enum PrimarySecret {
    Passphrase(Vec<u8>),
    PlatformSeed([u8; 32]),
}

impl PrimarySecret {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Passphrase(value) => value,
            Self::PlatformSeed(seed) => seed,
        }
    }

    pub fn policy(&self, spec_policy: UnlockPolicy) -> UnlockPolicy {
        match self {
            Self::PlatformSeed(_) => UnlockPolicy::PlatformSeed,
            Self::Passphrase(_) => match spec_policy {
                UnlockPolicy::PlatformSeed => UnlockPolicy::Passphrase,
                other => other,
            },
        }
    }
}

/// Per-install genesis inputs.  Tests fix the node seeds so certificates can
/// be minted for the exact key; live installs leave them `None`.
pub struct GenesisInputs {
    pub primary: PrimarySecret,
    pub operator: Option<Vec<u8>>,
    pub recovery: Option<Vec<u8>>,
    pub node_x25519_seed: Option<[u8; 32]>,
    pub beacon_seed: Option<[u8; 32]>,
    pub sas: Option<String>,
}

/// The authority claim exchange for an online `r9enroll://` ticket: 80-byte
/// CSR in, `R9EB1` bundle out.  Live installs use the 9P/tcp endpoint;
/// tests inject a responder.
pub trait EnrollClaim {
    fn claim(&mut self, endpoint: &str, request: &[u8; 80]) -> Result<Vec<u8>, String>;
}


/// What a genesis run did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisReport {
    pub scenario: &'static str,
    pub root_ca_pub: String,
    pub primary_seq: u64,
    pub operator_seq: Option<u64>,
    pub recovery_path: Option<String>,
    pub crl_path: Option<String>,
    pub cert_serial: Option<u32>,
}

const ROOT_KID: u16 = 1;
const SUB_KID: u16 = 2;
const EPOCH: u16 = 1;
const EXPIRES: u16 = 100;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

fn random32(entropy: &mut dyn EntropySource) -> Result<Zeroizing<[u8; 32]>, String> {
    let mut out = Zeroizing::new([0u8; 32]);
    entropy.fill(&mut out[..]).map_err(|e| e.to_string())?;
    Ok(out)
}

fn choose_seed(
    fixed: Option<[u8; 32]>,
    entropy: &mut dyn EntropySource,
) -> Result<Zeroizing<[u8; 32]>, String> {
    match fixed {
        Some(seed) => Ok(Zeroizing::new(seed)),
        None => random32(entropy),
    }
}

fn patch_root_ca_pub(config_path: &str, ca_pub: &str) -> Result<(), String> {
    let source = fs::read_to_string(config_path).map_err(|e| format!("{config_path}: {e}"))?;
    let patched = patch_nix_attr_lossless(
        &source,
        &["mesh", "authority", "rootCaPub"],
        &NixValue::Str(ca_pub.to_owned()),
    )
    .map_err(|e| format!("patch {config_path}: {e}"))?;
    crate::generation::rewrite_file(Path::new(config_path), patched.as_bytes())
        .map_err(|e| format!("write {config_path}: {e}"))
}

fn seal_into_device(
    path: &str,
    kind: VaultKind,
    policy: UnlockPolicy,
    secret: &[u8],
    lines: &[u8],
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
) -> Result<u64, String> {
    let mut store = FileBlockStore::open(path).map_err(|e| e.to_string())?;
    commit_vault_record(&mut store, kind, policy, secret, lines, entropy, params)
        .map_err(|e| e.to_string())
}

/// Seals the kid=1 recovery bundle with a fresh salt and nonce under the
/// recovery passphrase (dual-operator KDF).
pub fn seal_recovery_bundle(
    secret: &[u8],
    payload: &[u8],
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
) -> Result<Vec<u8>, String> {
    let mut material = Zeroizing::new([0u8; 44]);
    entropy.fill(&mut material[..]).map_err(|e| e.to_string())?;
    let mut salt = [0u8; 32];
    salt.copy_from_slice(&material[..32]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&material[32..]);
    seal_vault_record_with_params(
        VaultKind::OperatorAuthorityKeys,
        1,
        UnlockPolicy::DualOperator,
        secret,
        salt,
        nonce,
        payload,
        params,
    )
    .map_err(|e| e.to_string())
}

pub fn unseal_recovery_bundle(
    secret: &[u8],
    record: &[u8],
    params: &KdfParams,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let (_seq, plaintext) =
        unseal_vault_record_with_params(VaultKind::OperatorAuthorityKeys, record, secret, params)
            .map_err(|e| e.to_string())?;
    Ok(plaintext)
}

/// Builds and signs a 152-byte certificate.  The authority flag changes the
/// NodeId binding rule: an AUTHORITY binds its X25519 and Ed25519 keys with
/// `authority_binding_id`; a leaf binds `node_id_from_pubkey`.
#[allow(clippy::too_many_arguments)]
fn mint_cert(
    signer_seed: &[u8; 32],
    domain: &str,
    issuer_kid: u16,
    serial: u32,
    uid: u32,
    groups: u64,
    flags: u8,
    static_x25519_pub: [u8; 32],
    ed25519_sign_pub: Option<[u8; 32]>,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = EPOCH.to_le_bytes();
    cert.expires_epoch_le = EXPIRES.to_le_bytes();
    cert.issuer_key_id_le = issuer_kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(domain);
    cert.node_id = match ed25519_sign_pub {
        Some(sign_pub) => authority_binding_id(&static_x25519_pub, &sign_pub),
        None => node_id_from_pubkey(&static_x25519_pub),
    };
    cert.static_x25519_pub = static_x25519_pub;
    cert.sign_in_place(&DalekEd25519, signer_seed);
    cert
}

fn write_initial_crl(
    path: &Path,
    ca_seed: &[u8; 32],
    dom: &str,
    kid: u16,
) -> Result<(), String> {
    let serials = RoaringSerials::empty();
    let uids = RoaringSet::from_values(std::iter::empty()).to_bytes();
    let header = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        ca_seed,
        kid,
        1,
        0,
        EPOCH,
        &hash_auth_domain(dom),
        &serials,
        &uids,
    );
    let mut out = Vec::with_capacity(SIGNED_CRL_HDR_LEN + serials.len() + uids.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&serials);
    out.extend_from_slice(&uids);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

struct RoaringSerials;
impl RoaringSerials {
    fn empty() -> Vec<u8> {
        RoaringSet::from_values(std::iter::empty()).to_bytes()
    }
}

fn mesh_key_line(dom: &str, kid: u16, pubkey: &[u8; 32]) -> String {
    format!("key proto=mesh_ca dom={dom} kid={kid} epoch={EPOCH} pub={}", hex(pubkey))
}

struct StagedMeshIdentity {
    ca_seed: Zeroizing<[u8; 32]>,
    ca_pub: [u8; 32],
    kid: u16,
    epoch: u16,
    psk: Zeroizing<[u8; 32]>,
    server_x25519: Zeroizing<[u8; 32]>,
    server_ed25519: Zeroizing<[u8; 32]>,
    server_node: [u8; 16],
    server_pub: [u8; 32],
    server_cert_hex: String,
    server_serial: u32,
}

fn read_hex32_file(path: &Path) -> Result<Zeroizing<[u8; 32]>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value = hex32(text.trim())
        .ok_or_else(|| format!("{}: expected 64 hex digits", path.display()))?;
    Ok(Zeroizing::new(value))
}

fn staged_mesh_identity(
    spec: &NodeSpec,
    paths: &GenesisPaths,
) -> Result<Option<StagedMeshIdentity>, String> {
    let dir = paths.resolve(&format!("/adm/mesh/{}", spec.domain));
    if !dir.exists() {
        return Ok(None);
    }
    let state_path = dir.join("state");
    let state = fs::read_to_string(&state_path)
        .map_err(|e| format!("staged mesh state {}: {e}", state_path.display()))?;
    let mut kind = None;
    let mut kid = None;
    let mut epoch = None;
    for line in state.lines() {
        match line.split_once('=') {
            Some(("kind", value)) => kind = Some(value.to_owned()),
            Some(("kid", value)) => kid = value.parse::<u16>().ok(),
            Some(("epoch", value)) => epoch = value.parse::<u16>().ok(),
            _ => {}
        }
    }
    if kind.as_deref() != Some("authority") {
        return Err(format!(
            "staged mesh state {} is not an authority identity (kind={kind:?})",
            dir.display()
        ));
    }
    let kid = kid.ok_or("staged mesh state: missing kid")?;
    let epoch = epoch.ok_or("staged mesh state: missing epoch")?;
    let ca_seed = read_hex32_file(&dir.join("ca.key"))?;
    let ca_pub = *read_hex32_file(&dir.join("ca.pub"))?;
    if DalekEd25519.pubkey_from_seed(&ca_seed) != ca_pub {
        return Err("staged mesh state: ca.key does not match ca.pub".to_owned());
    }
    let psk = read_hex32_file(&dir.join("dom.psk"))?;
    let server_x25519 = read_hex32_file(&dir.join("server.x25519"))?;
    let server_ed25519 = read_hex32_file(&dir.join("server.ed25519"))?;
    let server_pub = X25519.pubkey_from_secret(&server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    let cert_path = dir.join("peers").join(format!("{}.cert", hex(&server_node)));
    let cert_raw = fs::read(&cert_path)
        .map_err(|e| format!("staged mesh server certificate {}: {e}", cert_path.display()))?;
    let server_cert = MeshCert::from_bytes(&cert_raw)
        .map_err(|e| format!("staged mesh server certificate: {e:?}"))?;
    let authority = InlineAuthorityDir {
        root_kid: kid,
        root_ed25519_pub: ca_pub,
        delegated: None,
    };
    server_cert
        .verify_chain(
            &DalekEd25519,
            &RoaringCrl::default(),
            &authority,
            &hash_auth_domain(&spec.domain),
            CertFlags::NODE,
            epoch,
            Some(&server_pub),
        )
        .map_err(|e| format!("staged mesh server certificate refused: {e:?}"))?;
    if server_cert.node_id != server_node
        || server_cert.static_x25519_pub != server_pub
        || server_cert.cert_flags != CertFlags::NODE
    {
        return Err("staged mesh server certificate does not bind the server identity".to_owned());
    }
    Ok(Some(StagedMeshIdentity {
        ca_seed,
        ca_pub,
        kid,
        epoch,
        psk,
        server_x25519,
        server_ed25519,
        server_node,
        server_pub,
        server_cert_hex: hex(&server_cert.to_bytes()),
        server_serial: server_cert.serial_id(),
    }))
}

fn staged_join_identity(
    spec: &NodeSpec,
    paths: &GenesisPaths,
) -> Result<Option<(String, String, u32)>, String> {
    let dir = paths.resolve(&format!("/adm/mesh/{}", spec.domain));
    if !dir.exists() {
        return Ok(None);
    }
    let state_path = dir.join("state");
    let state = fs::read_to_string(&state_path)
        .map_err(|e| format!("staged mesh state {}: {e}", state_path.display()))?;
    let mut kind = None;
    let mut kid = None;
    let mut epoch = None;
    for line in state.lines() {
        match line.split_once('=') {
            Some(("kind", value)) => kind = Some(value.to_owned()),
            Some(("kid", value)) => kid = value.parse::<u16>().ok(),
            Some(("epoch", value)) => epoch = value.parse::<u16>().ok(),
            _ => {}
        }
    }
    if kind.as_deref() != Some("joined") {
        return Ok(None);
    }
    let kid = kid.ok_or("staged joined mesh state: missing kid")?;
    let epoch = epoch.ok_or("staged joined mesh state: missing epoch")?;
    let ca_pub = *read_hex32_file(&dir.join("ca.pub"))?;
    if let Some(pinned) = spec.join.root_ca_pub.as_deref().and_then(hex32)
        && pinned != ca_pub
    {
        return Err("staged joined mesh CA does not match mesh.join.rootCaPub".to_owned());
    }
    let psk = read_hex32_file(&dir.join("dom.psk"))?;
    let server_x25519 = read_hex32_file(&dir.join("server.x25519"))?;
    let server_ed25519 = read_hex32_file(&dir.join("server.ed25519"))?;
    let server_pub = X25519.pubkey_from_secret(&server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    let cert_path = dir.join("peers").join(format!("{}.cert", hex(&server_node)));
    let cert_raw = fs::read(&cert_path)
        .map_err(|e| format!("staged mesh server certificate {}: {e}", cert_path.display()))?;
    let server_cert = MeshCert::from_bytes(&cert_raw)
        .map_err(|e| format!("staged mesh server certificate: {e:?}"))?;
    let authority = InlineAuthorityDir {
        root_kid: kid,
        root_ed25519_pub: ca_pub,
        delegated: None,
    };
    server_cert
        .verify_chain(
            &DalekEd25519,
            &RoaringCrl::default(),
            &authority,
            &hash_auth_domain(&spec.domain),
            CertFlags::NODE,
            epoch,
            Some(&server_pub),
        )
        .map_err(|e| format!("staged joined server certificate refused: {e:?}"))?;
    let psk_hex = hex(&psk[..]);
    let lines = format!(
        "key proto=mesh_ca dom={} kid={kid} epoch={epoch} pub={}\n\
         key proto=mesh_peer dom={} !psk={psk_hex}\n\
         key proto=mesh_peer dom={} node={} rs={} !psk={psk_hex}\n\
         key proto=mesh_id role=server dom={} !priv={} !sign={} cert={}\n",
        spec.domain,
        hex(&ca_pub),
        spec.domain,
        spec.domain,
        hex(&server_node[..]),
        hex(&server_pub),
        spec.domain,
        hex(&server_x25519[..]),
        hex(&server_ed25519[..]),
        hex(&server_cert.to_bytes()),
    );
    Ok(Some((hex(&ca_pub), lines, server_cert.serial_id())))
}

fn staged_mesh_primary_lines(dom: &str, mesh: &StagedMeshIdentity) -> String {
    let psk = hex(&mesh.psk[..]);
    format!(
        "key proto=mesh_ca dom={dom} kid={} epoch={} pub={}\n\
         key proto=mesh_peer dom={dom} !psk={psk}\n\
         key proto=mesh_peer dom={dom} node={} rs={} !psk={psk}\n\
         key proto=mesh_id role=server dom={dom} !priv={} !sign={} cert={}\n",
        mesh.kid,
        mesh.epoch,
        hex(&mesh.ca_pub),
        hex(&mesh.server_node[..]),
        hex(&mesh.server_pub),
        hex(&mesh.server_x25519[..]),
        hex(&mesh.server_ed25519[..]),
        mesh.server_cert_hex,
    )
}

fn write_config_scenario_1a(
    spec: &NodeSpec,
    config_path: &str,
    paths: &GenesisPaths,
    inputs: &GenesisInputs,
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
    op_params: &KdfParams,
) -> Result<GenesisReport, String> {
    let dom = spec.domain.as_str();
    let staged = staged_mesh_identity(spec, paths)?;
    let mut root_seed = match &staged {
        Some(mesh) => Zeroizing::new(*mesh.ca_seed),
        None => random32(entropy)?,
    };
    let mut sub_seed = random32(entropy)?;
    let node_seed = match &staged {
        Some(_) => Zeroizing::new([0u8; 32]),
        None => choose_seed(inputs.node_x25519_seed, entropy)?,
    };
    let beacon_seed = match &staged {
        Some(_) => Zeroizing::new([0u8; 32]),
        None => choose_seed(inputs.beacon_seed, entropy)?,
    };
    let psk = match &staged {
        Some(mesh) => Zeroizing::new(*mesh.psk),
        None => random32(entropy)?,
    };

    let root_pub = DalekEd25519.pubkey_from_seed(&root_seed);
    let sub_pub = DalekEd25519.pubkey_from_seed(&sub_seed);
    let node_pub = X25519.pubkey_from_secret(&node_seed);
    let root_pub_hex = hex(&root_pub);

    // Root kid=1 and sub-authority kid=2 AUTHORITY certificates.  The sub
    // cert binds its Ed25519 signing key with authority_binding_id and uses
    // serial 2 = its issuer kid (enrollsrv's convention).
    let sub_static = X25519.pubkey_from_secret(&sub_seed);
    let sub_cert = mint_cert(
        &root_seed,
        dom,
        ROOT_KID,
        SUB_KID as u32,
        0,
        u64::MAX,
        CertFlags::AUTHORITY,
        sub_static,
        Some(sub_pub),
    );
    let root_cert = mint_cert(
        &root_seed,
        dom,
        ROOT_KID,
        ROOT_KID as u32,
        0,
        u64::MAX,
        CertFlags::AUTHORITY,
        X25519.pubkey_from_secret(&root_seed),
        Some(root_pub),
    );
    let node_cert = mint_cert(
        &sub_seed,
        dom,
        SUB_KID,
        1,
        0,
        u64::MAX,
        CertFlags::NODE,
        node_pub,
        None,
    );

    // Primary vault: root trust anchor, cluster PSK, node key with the
    // presented sub-authority chain.  kid=1's !signpriv is never here.
    let primary_lines = match &staged {
        Some(mesh) => staged_mesh_primary_lines(dom, mesh),
        None => format!(
            "{} cert={}\n\
             key proto=mesh_peer dom={dom} !psk={}\n\
             key proto=mesh_id dom={dom} role=client !priv={} !sign={} cert={} subca={} subca_pub={}\n",
            mesh_key_line(dom, ROOT_KID, &root_pub),
            hex(&root_cert.to_bytes()),
            hex(&psk[..]),
            hex(&node_seed[..]),
            hex(&beacon_seed[..]),
            hex(&node_cert.to_bytes()),
            hex(&sub_cert.to_bytes()),
            hex(&sub_pub),
        ),
    };
    let primary_policy = inputs.primary.policy(spec.unlock_policy);
    let primary_seq = seal_into_device(
        &spec.nvram_partition,
        VaultKind::PrimaryNodeKeys,
        primary_policy,
        inputs.primary.bytes(),
        primary_lines.as_bytes(),
        entropy,
        params,
    )?;

    // Operator sub-vault: kid=2 !signpriv under the operator passphrase.
    let operator_secret = inputs
        .operator
        .clone()
        .ok_or("scenario 1A requires an operator passphrase for the sub-vault")?;
    let operator_lines = format!(
        "key proto=mesh_ca dom={dom} kid={SUB_KID} epoch={EPOCH} pub={} cert={} !signpriv={}\n",
        hex(&sub_pub),
        hex(&sub_cert.to_bytes()),
        hex(&sub_seed[..])
    );
    let operator_seq = seal_into_device(
        &spec.nvram_partition,
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::DualOperator,
        &operator_secret,
        operator_lines.as_bytes(),
        entropy,
        op_params,
    )?;

    // Encrypted kid=1 recovery bundle.
    let recovery_secret = inputs
        .recovery
        .clone()
        .ok_or("scenario 1A requires a recovery passphrase")?;
    let recovery_path = paths.resolve("/cfg/r9/root-kid1.recovery");
    if let Some(parent) = recovery_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let recovery_payload = format!("kid=1 seed={}\npub={}\n", hex(&root_seed[..]), root_pub_hex);
    let recovery_record =
        seal_recovery_bundle(&recovery_secret, recovery_payload.as_bytes(), entropy, op_params)?;
    fs::write(&recovery_path, recovery_record)
        .map_err(|e| format!("{}: {e}", recovery_path.display()))?;

    // Start the domain CRL at crl_seq = 1 under kid=1 (before the scrub).
    // A staged meshsetup authority already carries its signed CRL and users.
    let crl_path = paths.resolve(&format!("/n/dom/{dom}/revoked.roar"));
    if staged.is_none() {
        write_initial_crl(&crl_path, &root_seed, dom, ROOT_KID)?;
    }

    // kid=1's !signpriv is now only in the encrypted recovery bundle.
    root_seed.zeroize();
    core::hint::black_box(root_seed.as_ref());
    sub_seed.zeroize();
    core::hint::black_box(sub_seed.as_ref());

    // Patch rootCaPub losslessly into configuration.nix.
    patch_root_ca_pub(config_path, &root_pub_hex)?;

    Ok(GenesisReport {
        scenario: "1A",
        root_ca_pub: root_pub_hex,
        primary_seq,
        operator_seq: Some(operator_seq),
        recovery_path: Some(recovery_path.to_string_lossy().into_owned()),
        crl_path: Some(crl_path.to_string_lossy().into_owned()),
        cert_serial: Some(
            staged.as_ref().map(|mesh| mesh.server_serial).unwrap_or_else(|| node_cert.serial_id()),
        ),
    })
}

fn write_config_scenario_1b(
    spec: &NodeSpec,
    config_path: &str,
    paths: &GenesisPaths,
    inputs: &GenesisInputs,
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
) -> Result<GenesisReport, String> {
    let dom = spec.domain.as_str();
    if let Some(mesh) = staged_mesh_identity(spec, paths)? {
        let primary_lines = staged_mesh_primary_lines(dom, &mesh);
        let primary_policy = inputs.primary.policy(spec.unlock_policy);
        let primary_seq = seal_into_device(
            &spec.nvram_partition,
            VaultKind::PrimaryNodeKeys,
            primary_policy,
            inputs.primary.bytes(),
            primary_lines.as_bytes(),
            entropy,
            params,
        )?;
        let root_pub_hex = hex(&mesh.ca_pub);
        patch_root_ca_pub(config_path, &root_pub_hex)?;
        return Ok(GenesisReport {
            scenario: "1B",
            root_ca_pub: root_pub_hex,
            primary_seq,
            operator_seq: None,
            recovery_path: None,
            crl_path: None,
            cert_serial: Some(mesh.server_serial),
        });
    }
    let root_seed = random32(entropy)?;
    let node_seed = choose_seed(inputs.node_x25519_seed, entropy)?;
    let beacon_seed = choose_seed(inputs.beacon_seed, entropy)?;
    let psk = random32(entropy)?;
    let root_pub = DalekEd25519.pubkey_from_seed(&root_seed);
    let node_pub = X25519.pubkey_from_secret(&node_seed);
    let root_pub_hex = hex(&root_pub);
    let node_cert = mint_cert(
        &root_seed,
        dom,
        ROOT_KID,
        1,
        0,
        u64::MAX,
        CertFlags::NODE | CertFlags::USER | CertFlags::AUTHORITY,
        node_pub,
        None,
    );
    let primary_lines = format!(
        "{}\n\
         key proto=mesh_peer dom={dom} !psk={}\n\
         key proto=mesh_id dom={dom} role=client !priv={} !sign={} cert={}\n",
        mesh_key_line(dom, ROOT_KID, &root_pub),
        hex(&psk[..]),
        hex(&node_seed[..]),
        hex(&beacon_seed[..]),
        hex(&node_cert.to_bytes()),
    );
    let primary_policy = inputs.primary.policy(spec.unlock_policy);
    let primary_seq = seal_into_device(
        &spec.nvram_partition,
        VaultKind::PrimaryNodeKeys,
        primary_policy,
        inputs.primary.bytes(),
        primary_lines.as_bytes(),
        entropy,
        params,
    )?;
    patch_root_ca_pub(config_path, &root_pub_hex)?;
    Ok(GenesisReport {
        scenario: "1B",
        root_ca_pub: root_pub_hex,
        primary_seq,
        operator_seq: None,
        recovery_path: None,
        crl_path: None,
        cert_serial: Some(node_cert.serial_id()),
    })
}

// ---- join: the r9enroll://v1/ invite and R9EB1 bundle, as enroll parses ----

const QR_PREFIX: &str = "r9enroll://v1/";
const QR_KIND_TICKET: u8 = 0x01;
const QR_KIND_OFFLINE_BUNDLE: u8 = 0x02;

#[allow(clippy::large_enum_variant)]
enum Invite {
    Online {
        domain: String,
        ca_kid: u16,
        ca_pub: [u8; 32],
        one_time_token: [u8; 32],
        edge_node_id: [u8; 16],
        edge_x25519_pub: [u8; 32],
        enroll_endpoint: String,
    },
    Offline {
        domain: String,
        ca_kid: u16,
        ca_pub: [u8; 32],
        user_cert: MeshCert,
        edge_cert: MeshCert,
        domain_psk: Option<[u8; 32]>,
    },
}

impl Invite {
    fn domain(&self) -> &str {
        match self {
            Self::Online { domain, .. } | Self::Offline { domain, .. } => domain,
        }
    }
    fn ca_kid(&self) -> u16 {
        match self {
            Self::Online { ca_kid, .. } | Self::Offline { ca_kid, .. } => *ca_kid,
        }
    }
    fn ca_pub(&self) -> &[u8; 32] {
        match self {
            Self::Online { ca_pub, .. } | Self::Offline { ca_pub, .. } => ca_pub,
        }
    }
}

fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4 + 1);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err("invite: not base64url".to_owned()),
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn take<'a>(buf: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8], String> {
    let end = cursor.checked_add(len).ok_or("invite: truncated")?;
    let slice = buf.get(*cursor..end).ok_or("invite: truncated")?;
    *cursor = end;
    Ok(slice)
}

fn read_lp_str(buf: &[u8], pos: usize) -> Result<(String, usize), String> {
    let len = *buf.get(pos).ok_or("invite: truncated")? as usize;
    if len == 0 || len > 255 {
        return Err("invite: bad length".to_owned());
    }
    let end = pos.checked_add(1 + len).ok_or("invite: truncated")?;
    let bytes = buf.get(pos + 1..end).ok_or("invite: truncated")?;
    let text = std::str::from_utf8(bytes).map_err(|_| "invite: bad utf8")?.to_owned();
    Ok((text, end))
}

fn parse_invite(uri: &str) -> Result<Invite, String> {
    let encoded = uri.trim().strip_prefix(QR_PREFIX).ok_or_else(|| {
        format!("invite refused: not an {QR_PREFIX} URI (r9join:// is not the scheme enroll parses)")
    })?;
    let raw = decode_base64url_nopad(encoded)?;
    if raw.len() < 41 || &raw[0..5] != b"R9QR1" {
        return Err("invite refused: bad magic".to_owned());
    }
    let kind = raw[5];
    let ca_kid = u16::from_le_bytes([raw[6], raw[7]]);
    let mut ca_pub = [0u8; 32];
    ca_pub.copy_from_slice(&raw[8..40]);
    let (domain, cursor) = read_lp_str(&raw, 40)?;
    match kind {
        QR_KIND_TICKET => {
            let mut cursor = cursor;
            let mut edge_node_id = [0u8; 16];
            edge_node_id.copy_from_slice(take(&raw, &mut cursor, 16)?);
            let mut edge_x25519_pub = [0u8; 32];
            edge_x25519_pub.copy_from_slice(take(&raw, &mut cursor, 32)?);
            if node_id_from_pubkey(&edge_x25519_pub) != edge_node_id {
                return Err("invite refused: edge node id mismatch".to_owned());
            }
            let mut one_time_token = [0u8; 32];
            one_time_token.copy_from_slice(take(&raw, &mut cursor, 32)?);
            let (_edge_dial, next) = read_lp_str(&raw, cursor)?;
            let (enroll_endpoint, end) = read_lp_str(&raw, next)?;
            if end != raw.len() {
                return Err("invite refused: bad length".to_owned());
            }
            Ok(Invite::Online {
                domain,
                ca_kid,
                ca_pub,
                one_time_token,
                edge_node_id,
                edge_x25519_pub,
                enroll_endpoint,
            })
        }
        QR_KIND_OFFLINE_BUNDLE => {
            let mut cursor = cursor;
            let user_cert = MeshCert::from_bytes(take(&raw, &mut cursor, 152)?)
                .map_err(|e| format!("invite refused: user cert {e:?}"))?;
            let edge_cert = MeshCert::from_bytes(take(&raw, &mut cursor, 152)?)
                .map_err(|e| format!("invite refused: edge cert {e:?}"))?;
            let (_edge_dial, end) = read_lp_str(&raw, cursor)?;
            let domain_psk = match raw.len() - end {
                0 => None,
                32 => {
                    let mut psk = [0u8; 32];
                    psk.copy_from_slice(&raw[end..]);
                    Some(psk)
                }
                _ => return Err("invite refused: bad length".to_owned()),
            };
            if user_cert.version != MESH_CERT_VERSION
                || (user_cert.cert_flags & (CertFlags::NODE | CertFlags::USER))
                    != (CertFlags::NODE | CertFlags::USER)
            {
                return Err("invite refused: offline user cert roles".to_owned());
            }
            if edge_cert.version != MESH_CERT_VERSION
                || (edge_cert.cert_flags & CertFlags::NODE) == 0
            {
                return Err("invite refused: edge cert roles".to_owned());
            }
            Ok(Invite::Offline { domain, ca_kid, ca_pub, user_cert, edge_cert, domain_psk })
        }
        _ => Err("invite refused: unsupported kind".to_owned()),
    }
}

struct Bundle {
    has_subca: bool,
    ca_kid: u16,
    current_epoch: u16,
    ca_pub: [u8; 32],
    user_cert: MeshCert,
    subca_cert: MeshCert,
    subca_ed25519_pub: [u8; 32],
    edge_cert: MeshCert,
    wrapped_psk: Option<[u8; 32]>,
}

fn parse_bundle(buf: &[u8]) -> Result<Bundle, String> {
    if buf.len() < 6 || &buf[0..5] != b"R9EB1" {
        return Err("bundle refused: bad magic".to_owned());
    }
    if buf[5] & !0x03 != 0 {
        return Err("bundle refused: unsupported flags".to_owned());
    }
    let has_subca = buf[5] & 0x01 != 0;
    let has_psk = buf[5] & 0x02 != 0;
    let psk_at = if has_subca { 532 } else { 500 };
    let expected = psk_at + if has_psk { 32 } else { 0 };
    if buf.len() != expected {
        return Err("bundle refused: truncated".to_owned());
    }
    let ca_kid = u16::from_le_bytes([buf[6], buf[7]]);
    let current_epoch = u16::from_le_bytes([buf[8], buf[9]]);
    let mut ca_pub = [0u8; 32];
    ca_pub.copy_from_slice(&buf[12..44]);
    let user_cert =
        MeshCert::from_bytes(&buf[44..196]).map_err(|e| format!("bundle refused: {e:?}"))?;
    let subca_cert = if has_subca {
        MeshCert::from_bytes(&buf[196..348]).map_err(|e| format!("bundle refused: {e:?}"))?
    } else {
        MeshCert::empty()
    };
    let edge_cert =
        MeshCert::from_bytes(&buf[348..500]).map_err(|e| format!("bundle refused: {e:?}"))?;
    let mut subca_ed25519_pub = [0u8; 32];
    if has_subca {
        subca_ed25519_pub.copy_from_slice(&buf[500..532]);
    }
    let wrapped_psk = has_psk.then(|| {
        let mut psk = [0u8; 32];
        psk.copy_from_slice(&buf[psk_at..psk_at + 32]);
        psk
    });
    Ok(Bundle {
        has_subca,
        ca_kid,
        current_epoch,
        ca_pub,
        user_cert,
        subca_cert,
        subca_ed25519_pub,
        edge_cert,
        wrapped_psk,
    })
}

fn psk_wrap_pad(one_time_token: &[u8; 32], static_x25519_pub: &[u8; 32]) -> [u8; 32] {
    let mut msg = [0u8; 13 + 32];
    msg[..13].copy_from_slice(b"r9 enroll psk");
    msg[13..].copy_from_slice(static_x25519_pub);
    blake3_keyed(one_time_token, &msg)
}

fn wrap_psk(psk: &[u8; 32], one_time_token: &[u8; 32], pub_key: &[u8; 32]) -> [u8; 32] {
    let pad = psk_wrap_pad(one_time_token, pub_key);
    let mut out = [0u8; 32];
    for ((o, a), b) in out.iter_mut().zip(psk.iter()).zip(pad.iter()) {
        *o = a ^ b;
    }
    out
}

fn build_claim_request(one_time_token: &[u8; 32], local_pub: &[u8; 32]) -> [u8; 80] {
    let mut hasher = Blake3::new();
    hasher.update(b"r9 invite id");
    hasher.update(one_time_token);
    let digest = hasher.finalize();
    let mac = blake3_keyed(one_time_token, local_pub);
    let mut out = [0u8; 80];
    out[..16].copy_from_slice(&digest[..16]);
    out[16..48].copy_from_slice(local_pub);
    out[48..].copy_from_slice(&mac);
    out
}

fn verify_pinned_anchor(spec: &NodeSpec, invite: &Invite) -> Result<[u8; 32], String> {
    let pinned = spec
        .join
        .root_ca_pub
        .as_deref()
        .ok_or("mesh.join.rootCaPub is required for join")?;
    let pinned = hex32(pinned).ok_or("mesh.join.rootCaPub is not 64 hex digits")?;
    if invite.ca_pub() != &pinned {
        return Err("invite refused: root authority mismatch with mesh.join.rootCaPub".to_owned());
    }
    if invite.domain() != spec.domain {
        return Err(format!(
            "invite refused: domain {} does not match networking.domain {}",
            invite.domain(),
            spec.domain
        ));
    }
    Ok(pinned)
}

fn verify_leaf(
    cert: &MeshCert,
    dir: &InlineAuthorityDir,
    domain: &str,
    role: u8,
    epoch: u16,
    expected_pub: Option<&[u8; 32]>,
) -> Result<(), String> {
    if cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Err("certificate refused: an AUTHORITY certificate is not a leaf".to_owned());
    }
    cert.verify_chain(
        &DalekEd25519,
        &RoaringCrl::default(),
        dir,
        &hash_auth_domain(domain),
        role,
        epoch,
        expected_pub,
    )
    .map_err(|e| format!("certificate refused: {e:?}"))?;
    Ok(())
}

fn verify_bundle(
    bundle: &Bundle,
    ca_kid: u16,
    pinned: &[u8; 32],
    domain: &str,
    local_pub: &[u8; 32],
) -> Result<(MeshCert, MeshCert, u16), String> {
    if bundle.ca_kid != ca_kid || bundle.ca_pub != *pinned {
        return Err("bundle refused: root authority mismatch".to_owned());
    }
    let delegated = bundle.has_subca.then(|| {
        (bundle.user_cert.issuer_key_id(), bundle.subca_cert, bundle.subca_ed25519_pub)
    });
    let dir = InlineAuthorityDir { root_kid: ca_kid, root_ed25519_pub: *pinned, delegated };
    let epoch = bundle.current_epoch.max(EPOCH);
    verify_leaf(&bundle.user_cert, &dir, domain, CertFlags::NODE, epoch, Some(local_pub))?;
    verify_leaf(&bundle.edge_cert, &dir, domain, CertFlags::NODE, epoch, None)?;
    Ok((bundle.user_cert, bundle.edge_cert, epoch))
}

#[allow(clippy::type_complexity)]
fn verify_offline_invite(
    invite: &Invite,
    pinned: &[u8; 32],
    domain: &str,
    local_pub: &[u8; 32],
) -> Result<(MeshCert, MeshCert, Option<[u8; 32]>, u16), String> {
    let Invite::Offline { ca_kid, user_cert, edge_cert, domain_psk, .. } = invite else {
        return Err("invite is not an offline bundle".to_owned());
    };
    if *ca_kid != invite.ca_kid() || invite.ca_pub() != pinned {
        return Err("invite refused: root authority mismatch".to_owned());
    }
    let dir = InlineAuthorityDir { root_kid: *ca_kid, root_ed25519_pub: *pinned, delegated: None };
    let epoch = EPOCH;
    verify_leaf(
        user_cert,
        &dir,
        domain,
        CertFlags::NODE | CertFlags::USER,
        epoch,
        Some(local_pub),
    )?;
    verify_leaf(edge_cert, &dir, domain, CertFlags::NODE, epoch, None)?;
    // qr_enroll's offline edge check also binds edge node id to its pubkey.
    if node_id_from_pubkey(&edge_cert.static_x25519_pub) != edge_cert.node_id {
        return Err("invite refused: edge node id mismatch".to_owned());
    }
    Ok((*user_cert, *edge_cert, *domain_psk, epoch))
}

/// The installer's 8-hex SAS fingerprint (`compute_sas_fingerprint` in
/// `inst`): domain-separated over `(domain, root CA, node X25519, node
/// Ed25519)`.
pub fn interactive_sas(
    domain: &str,
    root_ca_pub: &[u8; 32],
    node_x25519_pub: &[u8; 32],
    node_ed25519_pub: &[u8; 32],
) -> String {
    let mut domain_hash = Blake3::new();
    domain_hash.update(b"r9 mesh domain hash v1");
    domain_hash.update(domain.as_bytes());
    let domain_hash = domain_hash.finalize();
    let mut hasher = Blake3::new();
    hasher.update(b"r9 mesh sas v1");
    hasher.update(&domain_hash);
    hasher.update(root_ca_pub);
    hasher.update(node_x25519_pub);
    hasher.update(node_ed25519_pub);
    let digest = hasher.finalize();
    format!("{:02x}{:02x}-{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3])
}

fn sas_digits(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_lowercase()).collect()
}

fn write_config_scenario_join(
    spec: &NodeSpec,
    _config_path: &str,
    paths: &GenesisPaths,
    inputs: &GenesisInputs,
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
    claim: &mut dyn EnrollClaim,
) -> Result<GenesisReport, String> {
    let dom = spec.domain.as_str();
    if let Some((ca_pub_hex, primary_lines, serial)) = staged_join_identity(spec, paths)? {
        let primary_policy = inputs.primary.policy(spec.unlock_policy);
        let primary_seq = seal_into_device(
            &spec.nvram_partition,
            VaultKind::PrimaryNodeKeys,
            primary_policy,
            inputs.primary.bytes(),
            primary_lines.as_bytes(),
            entropy,
            params,
        )?;
        return Ok(GenesisReport {
            scenario: "2",
            root_ca_pub: ca_pub_hex,
            primary_seq,
            operator_seq: None,
            recovery_path: None,
            crl_path: None,
            cert_serial: Some(serial),
        });
    }
    let node_seed = choose_seed(inputs.node_x25519_seed, entropy)?;
    let beacon_seed = choose_seed(inputs.beacon_seed, entropy)?;
    let node_pub = X25519.pubkey_from_secret(&node_seed);
    let beacon_pub = DalekEd25519.pubkey_from_seed(&beacon_seed);

    let (invite, token_path): (Invite, Option<PathBuf>) = match spec.join.enrollment_method {
        EnrollmentMethod::TokenFile => {
            let path = spec
                .join
                .token_file
                .as_deref()
                .ok_or("mesh.join.tokenFile is required for token-file enrollment")?;
            let path = if Path::new(path).exists() {
                PathBuf::from(path)
            } else {
                paths.resolve(path)
            };
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let invite = parse_invite(&text)?;
            (invite, Some(path))
        }
        EnrollmentMethod::OfflineBundle => {
            let path = spec
                .join
                .bundle_file
                .as_deref()
                .ok_or("mesh.join.bundleFile is required for offline-bundle enrollment")?;
            let path = if Path::new(path).exists() {
                PathBuf::from(path)
            } else {
                paths.resolve(path)
            };
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            (parse_invite(&text)?, None)
        }
        EnrollmentMethod::InteractiveSas => {
            let pinned =
                spec.join.root_ca_pub.as_deref().and_then(hex32).ok_or(
                    "mesh.join.rootCaPub is required for interactive-sas enrollment",
                )?;
            let expected = sas_digits(&interactive_sas(dom, &pinned, &node_pub, &beacon_pub));
            let given = inputs
                .sas
                .as_deref()
                .ok_or("interactive-sas enrollment requires the 8-hex SAS")?;
            if sas_digits(given) != expected {
                return Err(format!(
                    "interactive-sas refused: SAS {given} does not match {expected}"
                ));
            }
            return Err(
                "interactive-sas: no authority exchange transport (use tokenFile or bundleFile)"
                    .to_owned(),
            );
        }
    };
    let pinned = verify_pinned_anchor(spec, &invite)?;
    let domain = invite.domain().to_string();
    let invite_ca_kid = invite.ca_kid();

    let (user_cert, edge_cert, psk, _epoch, serial): (MeshCert, MeshCert, [u8; 32], u16, u32) =
        match invite {
            Invite::Offline { domain_psk, .. } => {
                let (user, edge, psk, epoch) =
                    verify_offline_invite(&invite, &pinned, &domain, &node_pub)?;
                let psk = domain_psk
                    .or(psk)
                    .ok_or("invite carries no domain PSK; refusing (a vault must hold it)")?;
                (user, edge, psk, epoch, user.serial_id())
            }
            Invite::Online {
                one_time_token,
                enroll_endpoint,
                edge_node_id,
                edge_x25519_pub,
                ..
            } => {
                let request = build_claim_request(&one_time_token, &node_pub);
                let raw = claim
                    .claim(&enroll_endpoint, &request)
                    .map_err(|e| format!("claim refused: {e}"))?;
                let bundle = parse_bundle(&raw)?;
                if bundle.ca_kid != invite_ca_kid || bundle.ca_pub != pinned {
                    return Err("bundle refused: root authority mismatch".to_owned());
                }
                let (user, edge, epoch) =
                    verify_bundle(&bundle, invite_ca_kid, &pinned, &domain, &node_pub)?;
                if edge.static_x25519_pub != edge_x25519_pub || edge.node_id != edge_node_id {
                    return Err("bundle refused: the bundle's gateway is not the invite's".to_owned());
                }
                let wrapped = bundle
                    .wrapped_psk
                    .ok_or("bundle carries no domain PSK; refusing (a vault must hold it)")?;
                let psk = wrap_psk(&wrapped, &one_time_token, &node_pub);
                (user, edge, psk, epoch, user.serial_id())
            }
        };

    let lines = format!(
        "{}\n\
         key proto=mesh_peer dom={domain} !psk={}\n\
         key proto=mesh_peer dom={domain} node={} rs={} !psk={}\n\
         key proto=mesh_id dom={domain} role=client !priv={} !sign={} cert={}\n",
        mesh_key_line(&domain, invite_ca_kid, &pinned),
        hex(&psk[..]),
        hex(&edge_cert.node_id),
        hex(&edge_cert.static_x25519_pub),
        hex(&psk[..]),
        hex(&node_seed[..]),
        hex(&beacon_seed[..]),
        hex(&user_cert.to_bytes()),
    );
    let policy = inputs.primary.policy(spec.unlock_policy);
    let primary_seq = seal_into_device(
        &spec.nvram_partition,
        VaultKind::PrimaryNodeKeys,
        policy,
        inputs.primary.bytes(),
        lines.as_bytes(),
        entropy,
        params,
    )?;
    if let Some(path) = token_path {
        let _ = fs::remove_file(&path);
    }
    Ok(GenesisReport {
        scenario: "2",
        root_ca_pub: hex(&pinned),
        primary_seq,
        operator_seq: None,
        recovery_path: None,
        crl_path: None,
        cert_serial: Some(serial),
    })
}

/// Runs key genesis for `spec` (scenarios 1A, 1B or 2).  `config_path` is
/// the configuration file to patch back for 1A/1B; `params` seals the
/// primary vault (and PlatformSeed records); `op_params` seals the
/// dual-operator records (sub-vault and recovery bundle).
#[allow(clippy::too_many_arguments)]
pub fn run_genesis(
    spec: &NodeSpec,
    config_path: &str,
    paths: &GenesisPaths,
    inputs: &GenesisInputs,
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
    op_params: &KdfParams,
    claim: &mut dyn EnrollClaim,
) -> Result<GenesisReport, String> {
    if spec.authority.enable && spec.authority.mode == AuthorityMode::CompanySeed {
        write_config_scenario_1a(
            spec, config_path, paths, inputs, entropy, params, op_params,
        )
    } else if spec.authority.enable && spec.authority.mode == AuthorityMode::Standalone {
        write_config_scenario_1b(spec, config_path, paths, inputs, entropy, params)
    } else if spec.join.enable {
        write_config_scenario_join(spec, config_path, paths, inputs, entropy, params, claim)
    } else {
        Err("no genesis scenario enabled (mesh.authority.enable or mesh.join.enable)".to_owned())
    }
}

// ---- live install wiring ----

/// Whether `install` on `root` should run key genesis.  Only the live root
/// carries the devices and vault; an authority node always runs genesis
/// (scenario 1A/1B), while a join node runs it only when enrollment material
/// is configured: token-file with tokenFile, offline-bundle with bundleFile,
/// or interactive-sas with a non-empty R9_JOIN_SAS.  A test-domain join
/// config with none of those installs gen-0001 without genesis.
pub fn install_genesis_requested(spec: &NodeSpec, root: &Path, join_sas: Option<&str>) -> bool {
    if root != Path::new("/") {
        return false;
    }
    // A ram-ephemeral node has no NVRAM vault to seal into.  The installer's
    // staged mesh identity already lives under /adm/mesh and is projected into
    // factotum by meshsetup-activate; running genesis here would try to open
    // the literal path "ram-ephemeral" and fail the install.
    if spec.nvram_partition == "ram-ephemeral" {
        return false;
    }
    if spec.authority.enable {
        return true;
    }
    if !spec.join.enable {
        return false;
    }
    match spec.join.enrollment_method {
        EnrollmentMethod::TokenFile => {
            spec.join.token_file.as_deref().is_some_and(|path| !path.is_empty())
        }
        EnrollmentMethod::OfflineBundle => {
            spec.join.bundle_file.as_deref().is_some_and(|path| !path.is_empty())
        }
        EnrollmentMethod::InteractiveSas => join_sas.is_some_and(|sas| !sas.is_empty()),
    }
}

/// Live-install genesis helper: reads `/dev/platformseed` (falling back to
/// `#c/platformseed` on the live root) or the boot passphrase on the
/// console, seals the vaults with production KDF parameters and signs the
/// domain CRL at `crl_seq = 1`.  Called by `install` after the generation is
/// staged and before the pointer moves.
pub fn genesis_on_install(
    spec: &NodeSpec,
    config_path: &str,
    root: &Path,
    entropy: &mut dyn EntropySource,
) -> Result<GenesisReport, String> {
    let paths = GenesisPaths::for_root(root);
    let platform_seed = crate::nvram::read_platform_seed_for_root(root);
    let make_inputs = || -> Result<GenesisInputs, String> {
        if spec.authority.enable && spec.authority.mode == AuthorityMode::CompanySeed {
            let seed = platform_seed
                .ok_or("company-seed genesis requires a 32-byte /dev/platformseed")?;
            let mut primary_seed = [0u8; 32];
            primary_seed.copy_from_slice(&seed);
            let operator = std::env::var("R9_OPERATOR_PASSPHRASE")
                .ok()
                .filter(|s| !s.is_empty())
                .map(String::into_bytes)
                .unwrap_or_else(|| seed.to_vec());
            let recovery = std::env::var("R9_RECOVERY_PASSPHRASE")
                .ok()
                .filter(|s| !s.is_empty())
                .map(String::into_bytes)
                .unwrap_or_else(|| seed.to_vec());
            Ok(GenesisInputs {
                primary: PrimarySecret::PlatformSeed(primary_seed),
                operator: Some(operator),
                recovery: Some(recovery),
                node_x25519_seed: None,
                beacon_seed: None,
                sas: None,
            })
        } else if spec.join.enable {
            let seed = platform_seed
                .ok_or("join genesis requires a 32-byte /dev/platformseed")?;
            let mut primary_seed = [0u8; 32];
            primary_seed.copy_from_slice(&seed);
            let sas = std::env::var("R9_JOIN_SAS").ok().filter(|s| !s.is_empty());
            Ok(GenesisInputs {
                primary: PrimarySecret::PlatformSeed(primary_seed),
                operator: None,
                recovery: None,
                node_x25519_seed: None,
                beacon_seed: None,
                sas,
            })
        } else {
            let pass = match std::env::var("R9_BOOT_PASSPHRASE")
                .ok()
                .filter(|s| !s.is_empty())
            {
                Some(pass) => pass.into_bytes(),
                None => crate::nvram::prompt_console_passphrase(
                    "r9nvram Boot Passphrase: ",
                )?
                .to_vec(),
            };
            Ok(GenesisInputs {
                primary: PrimarySecret::Passphrase(pass),
                operator: None,
                recovery: None,
                node_x25519_seed: None,
                beacon_seed: None,
                sas: None,
            })
        }
    };
    let inputs = make_inputs()?;
    let primary_policy = inputs.primary.policy(spec.unlock_policy);
    let params = KdfParams::production_for(primary_policy);
    let op_params = KdfParams::production_for(UnlockPolicy::DualOperator);
    let mut claim = LiveClaim;
    run_genesis(spec, config_path, &paths, &inputs, entropy, &params, &op_params, &mut claim)
}

/// The live `enroll` claim exchange: a mounted `/mnt/enroll` file or a
/// `tcp!host!port` 9P2000 conversation (`enroll`'s `FileClaim`/`NinepClaim`).
pub struct LiveClaim;

fn live_claim(endpoint: &str, request: &[u8; 80]) -> Result<Vec<u8>, String> {
    if endpoint.starts_with('/') {
        let path = format!("{}/claim", endpoint.trim_end_matches('/'));
        use std::io::{Read, Write};
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{path}: {e}"))?;
        file.write_all(request).map_err(|e| format!("{path}: {e}"))?;
        let mut out = vec![0u8; 1024];
        let n = file.read(&mut out).map_err(|e| format!("{path}: {e}"))?;
        out.truncate(n);
        return Ok(out);
    }
    let mut parts = endpoint.split('!');
    let (Some("tcp"), Some(host), Some(port), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("claim endpoint {endpoint}: want tcp!host!port or a mounted /mnt/enroll"));
    };
    let addr = format!("{host}:{port}");
    let stream = std::net::TcpStream::connect(&addr).map_err(|e| format!("{endpoint}: {e}"))?;
    ninep_claim_exchange(stream, request)
}

fn ninep_claim_exchange<S: std::io::Read + std::io::Write>(
    mut stream: S,
    request: &[u8; 80],
) -> Result<Vec<u8>, String> {
    fn string(out: &mut Vec<u8>, value: &[u8]) {
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value);
    }
    fn send<S: std::io::Write>(stream: &mut S, message: &[u8]) -> Result<(), String> {
        stream.write_all(message).map_err(|e| format!("claim write: {e}"))?;
        stream.flush().map_err(|e| format!("claim flush: {e}"))
    }
    fn recv<S: std::io::Read>(stream: &mut S) -> Result<Vec<u8>, String> {
        let mut head = [0u8; 4];
        stream.read_exact(&mut head).map_err(|e| format!("claim read: {e}"))?;
        let size = u32::from_le_bytes(head) as usize;
        if !(7..=8192).contains(&size) {
            return Err("claim: bad 9P message length".to_owned());
        }
        let mut body = vec![0u8; size - 4];
        stream.read_exact(&mut body).map_err(|e| format!("claim read: {e}"))?;
        let mut message = head.to_vec();
        message.extend_from_slice(&body);
        if message[4] == 107 {
            // Rerror
            let len = u16::from_le_bytes([message[9], message[10]]) as usize;
            let text = message.get(11..11 + len).unwrap_or(b"");
            return Err(format!("enroll service: {}", String::from_utf8_lossy(text)));
        }
        Ok(message)
    }
    let mut body = Vec::new();
    body.push(100); // Tversion
    body.extend_from_slice(&0xffffu16.to_le_bytes());
    body.extend_from_slice(&(8192u32 + 24).to_le_bytes());
    string(&mut body, b"9P2000");
    let size = (4 + body.len()) as u32;
    let mut message = size.to_le_bytes().to_vec();
    message.extend_from_slice(&body);
    send(&mut stream, &message)?;
    let reply = recv(&mut stream)?;
    if reply[4] != 101 {
        return Err("claim: expected Rversion".to_owned());
    }
    // Tattach fid 0
    let mut body = vec![104];
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
    string(&mut body, b"none");
    string(&mut body, b"");
    send_framed(&mut stream, &body)?;
    if recv(&mut stream)?[4] != 105 {
        return Err("claim: attach refused".to_owned());
    }
    // Twalk fid 0 -> newfid 1 "claim"
    let mut body = vec![110];
    body.extend_from_slice(&2u16.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    string(&mut body, b"claim");
    send_framed(&mut stream, &body)?;
    let walk = recv(&mut stream)?;
    if walk[4] != 111 || walk.len() < 9 || u16::from_le_bytes([walk[7], walk[8]]) != 1 {
        return Err("enroll service: no claim".to_owned());
    }
    // Topen fid 1 ORDWR
    let mut body = vec![112];
    body.extend_from_slice(&3u16.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.push(2);
    send_framed(&mut stream, &body)?;
    if recv(&mut stream)?[4] != 113 {
        return Err("claim: open refused".to_owned());
    }
    // Twrite fid 1 offset 0 request
    let mut body = vec![118];
    body.extend_from_slice(&4u16.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&(request.len() as u32).to_le_bytes());
    body.extend_from_slice(request);
    send_framed(&mut stream, &body)?;
    if recv(&mut stream)?[4] != 119 {
        return Err("claim: write refused".to_owned());
    }
    // Tread fid 1 offset 0 4096
    let mut body = vec![116];
    body.extend_from_slice(&5u16.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&4096u32.to_le_bytes());
    send_framed(&mut stream, &body)?;
    let read = recv(&mut stream)?;
    if read[4] != 117 || read.len() < 11 {
        return Err("claim: expected Rread".to_owned());
    }
    let count = u32::from_le_bytes([read[7], read[8], read[9], read[10]]) as usize;
    let data = read.get(11..11 + count).ok_or("claim: short Rread")?;
    Ok(data.to_vec())
}

fn send_framed<S: std::io::Write>(stream: &mut S, body: &[u8]) -> Result<(), String> {
    let size = (4 + body.len()) as u32;
    let mut message = size.to_le_bytes().to_vec();
    message.extend_from_slice(body);
    stream.write_all(&message).map_err(|e| format!("claim write: {e}"))?;
    stream.flush().map_err(|e| format!("claim flush: {e}"))
}

impl EnrollClaim for LiveClaim {
    fn claim(&mut self, endpoint: &str, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        live_claim(endpoint, request)
    }
}
