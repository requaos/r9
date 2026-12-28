#![forbid(unsafe_code)]

//! Key genesis on `install` (`install` -> bootstrap).
//!
//! Authority genesis (scenarios 1A/1B) consumes the canonical staged
//! `meshsetup create` identity under `/adm/mesh/<domain>/` (canonical state,
//! `R9CRED\0\0` credentials, `R9CRL\0\0\0` CRL, `R9VAULT` profiles) and seals
//! its canonical ctl lines into the primary vault, patches `rootCaPub` into
//! `configuration.nix`, and records the staged certificate serial.
//!
//! Scenario 2 (`join`): the canonical staged `meshsetup join` identity under
//! `/adm/mesh/<domain>/` is verified against `mesh.join.rootCaPub` and its
//! canonical ctl lines are sealed into the primary vault. Canonical offline
//! enrollment is completed by `meshsetup join`; no legacy enrollment files
//! are read.
//!
//! Canonical ctl lines carry `mesh_ca` (`pub`, `issuer`), `mesh_peer`
//! (`!psk`, `node`/`rs`), and `mesh_id` (`issuer`, `kid`, `serial`, `cred`,
//! `!priv`, `!sign`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, CrlState, Domain, IssuerId, KeyId, NodeId, ParsedCredential, Principal, RootPin,
    Subject, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{Blake3, node_id_from_pubkey};
use r9_nixcfg::schema::{AuthorityMode, EnrollmentMethod, NodeSpec, UnlockPolicy};
use r9_nixcfg::{NixValue, patch_nix_attr_lossless};
use zeroize::Zeroizing;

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

/// Per-install genesis inputs. Staged canonical identity supplies the mesh
/// keys; tests may still supply the primary/recovery secrets.
pub struct GenesisInputs {
    pub primary: PrimarySecret,
    pub operator: Option<Vec<u8>>,
    pub recovery: Option<Vec<u8>>,
    pub node_x25519_seed: Option<[u8; 32]>,
    pub beacon_seed: Option<[u8; 32]>,
    pub sas: Option<String>,
}

/// Callback slot retained for the installer API; canonical join consumes the
/// staged meshsetup identity and never sends a claim request.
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
    pub cert_serial: Option<u64>,
}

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

struct StagedMeshIdentity {
    ca_seed: Zeroizing<[u8; 32]>,
    ca_pub: [u8; 32],
    issuer_id: [u8; 16],
    kid: u16,
    epoch: u16,
    psk: Zeroizing<[u8; 32]>,
    server_x25519: Zeroizing<[u8; 32]>,
    server_ed25519: Zeroizing<[u8; 32]>,
    server_node: [u8; 16],
    server_pub: [u8; 32],
    server_cred_hex: String,
    server_serial: u64,
    server_issuer_kid: u16,
}

fn read_hex32_file(path: &Path) -> Result<Zeroizing<[u8; 32]>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value = hex32(text.trim())
        .ok_or_else(|| format!("{}: expected 64 hex digits", path.display()))?;
    Ok(Zeroizing::new(value))
}

fn staged_hex16(text: &str) -> Result<[u8; 16], String> {
    if text.len() != 32 {
        return Err("expected 32 hex digits".to_owned());
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)
            .map_err(|_| "invalid hex".to_owned())?;
    }
    Ok(out)
}

fn staged_state_fields(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = dir.join("state");
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("staged mesh state {}: {e}", path.display()))?;
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("staged mesh state {}: malformed line", path.display()));
        };
        if fields.insert(key.to_string(), value.to_string()).is_some() {
            return Err(format!("staged mesh state {}: duplicate field {key}", path.display()));
        }
    }
    if fields.contains_key("version") {
        return Err(format!(
            "staged mesh state {}: legacy versioned state rejected; re-provision",
            path.display()
        ));
    }
    Ok(fields)
}

fn staged_field<'a>(fields: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    fields.get(name).map(String::as_str).ok_or_else(|| format!("staged mesh state: missing {name}"))
}

fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn staged_credential(
    dir: &Path,
    domain: &str,
    issuer_id: [u8; 16],
    kid: u16,
    ca_pub: [u8; 32],
    server_x25519: &[u8; 32],
    server_ed25519: &[u8; 32],
    expected_node: Option<[u8; 16]>,
) -> Result<(String, u64, u16, [u8; 32], [u8; 16]), String> {
    let server_pub = X25519.pubkey_from_secret(server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    if let Some(expected) = expected_node
        && expected != server_node
    {
        return Err("staged mesh server node does not match server.x25519".to_owned());
    }
    let pin = RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer_id).map_err(|_| "staged mesh issuer id is zero")?,
            kid: KeyId::new(kid).map_err(|_| "staged mesh kid is zero")?,
            ed25519_pub: ca_pub,
        },
    };
    let crl_path = dir.join("revoked.roar");
    let crl = fs::read(&crl_path)
        .map_err(|e| format!("staged mesh CRL {}: {e}", crl_path.display()))?;
    let published = fs::metadata(&crl_path)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("staged mesh CRL {}: {e}", crl_path.display()))?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let verified_crl = VerifiedCrl::verify(&crl, &pin, published)
        .map_err(|e| format!("staged mesh CRL refused: {e:?}"))?;
    let mut crl_state = CrlState::default();
    crl_state
        .publish(verified_crl, now_unix_secs())
        .map_err(|e| format!("staged mesh CRL refused: {e:?}"))?;
    let fresh = crl_state
        .fresh(now_unix_secs())
        .map_err(|e| format!("staged mesh CRL refused: {e:?}"))?;
    let cred_path = dir.join("peers").join(format!("{}.cred", hex(&server_node)));
    let cred_raw = fs::read(&cred_path)
        .map_err(|e| format!("staged mesh server credential {}: {e}", cred_path.display()))?;
    let parsed = ParsedCredential::from_bytes(&cred_raw)
        .map_err(|e| format!("staged mesh server credential: {e:?}"))?;
    let verified = parsed
        .verify(&pin, &server_pub, fresh.fields().current_epoch, &fresh)
        .map_err(|e| format!("staged mesh server credential refused: {e:?}"))?;
    let Principal::Node(pin_domain, node) = verified.principal() else {
        return Err("staged mesh server credential is not a NODE credential".to_owned());
    };
    if pin_domain != pin.domain || node != NodeId(server_node) {
        return Err("staged mesh server credential does not bind the server identity".to_owned());
    }
    let leaf = parsed.leaf();
    if leaf.fields.subject != Subject::Node
        || leaf.fields.static_x25519_pub != server_pub
        || leaf.fields.beacon_signing_pub() != Some(&DalekEd25519.pubkey_from_seed(server_ed25519))
    {
        return Err("staged mesh server credential does not bind the server identity".to_owned());
    }
    let reference = leaf.fields.reference;
    Ok((
        hex(&cred_raw),
        reference.serial.get(),
        leaf.fields.issuer_kid.get(),
        server_pub,
        *reference.issuer_id.as_bytes(),
    ))
}

fn staged_mesh_identity(
    spec: &NodeSpec,
    paths: &GenesisPaths,
) -> Result<Option<StagedMeshIdentity>, String> {
    let dir = paths.resolve(&format!("/adm/mesh/{}", spec.domain));
    if !dir.exists() {
        return Ok(None);
    }
    let fields = staged_state_fields(&dir)?;
    let kind = staged_field(&fields, "kind")?;
    if kind != "authority" {
        return Err(format!(
            "staged mesh state {} is not an authority identity (kind={kind:?})",
            dir.display()
        ));
    }
    if staged_field(&fields, "domain")? != spec.domain {
        return Err("staged mesh state names another domain".to_owned());
    }
    let issuer_text = staged_field(&fields, "issuer")?;
    let issuer_id = staged_hex16(issuer_text).map_err(|e| format!("staged mesh issuer: {e}"))?;
    if issuer_id == [0u8; 16] {
        return Err("staged mesh issuer id is zero".to_owned());
    }
    let kid = staged_field(&fields, "kid")?
        .parse::<u16>()
        .map_err(|_| "staged mesh state: bad kid")?;
    let epoch = staged_field(&fields, "epoch")?
        .parse::<u16>()
        .map_err(|_| "staged mesh state: bad epoch")?;
    let ca_seed = read_hex32_file(&dir.join("ca.key"))?;
    let ca_pub = *read_hex32_file(&dir.join("ca.pub"))?;
    if DalekEd25519.pubkey_from_seed(&ca_seed) != ca_pub {
        return Err("staged mesh state: ca.key does not match ca.pub".to_owned());
    }
    let psk = read_hex32_file(&dir.join("dom.psk"))?;
    let server_x25519 = read_hex32_file(&dir.join("server.x25519"))?;
    let server_ed25519 = read_hex32_file(&dir.join("server.ed25519"))?;
    let expected_node = fields
        .get("server_node")
        .map(|text| staged_hex16(text))
        .transpose()
        .map_err(|e| format!("staged mesh server_node: {e}"))?;
    let (server_cred_hex, server_serial, server_issuer_kid, server_pub, _) = staged_credential(
        &dir,
        &spec.domain,
        issuer_id,
        kid,
        ca_pub,
        &server_x25519,
        &server_ed25519,
        expected_node,
    )?;
    let server_node = node_id_from_pubkey(&server_pub);
    Ok(Some(StagedMeshIdentity {
        ca_seed,
        ca_pub,
        issuer_id,
        kid,
        epoch,
        psk,
        server_x25519,
        server_ed25519,
        server_node,
        server_pub,
        server_cred_hex,
        server_serial,
        server_issuer_kid,
    }))
}

fn staged_join_identity(
    spec: &NodeSpec,
    paths: &GenesisPaths,
) -> Result<Option<(String, String, u64)>, String> {
    let dir = paths.resolve(&format!("/adm/mesh/{}", spec.domain));
    if !dir.exists() {
        return Ok(None);
    }
    let fields = staged_state_fields(&dir)?;
    let kind = staged_field(&fields, "kind")?;
    if kind != "joined" {
        return Ok(None);
    }
    if staged_field(&fields, "domain")? != spec.domain {
        return Err("staged joined mesh state names another domain".to_owned());
    }
    let issuer_id = staged_hex16(staged_field(&fields, "issuer")?)
        .map_err(|e| format!("staged joined mesh issuer: {e}"))?;
    if issuer_id == [0u8; 16] {
        return Err("staged joined mesh issuer id is zero".to_owned());
    }
    let kid = staged_field(&fields, "kid")?
        .parse::<u16>()
        .map_err(|_| "staged joined mesh state: bad kid")?;
    let epoch = staged_field(&fields, "epoch")?
        .parse::<u16>()
        .map_err(|_| "staged joined mesh state: bad epoch")?;
    let ca_pub = *read_hex32_file(&dir.join("ca.pub"))?;
    if let Some(pinned) = spec.join.root_ca_pub.as_deref().and_then(hex32)
        && pinned != ca_pub
    {
        return Err("staged joined mesh CA does not match mesh.join.rootCaPub".to_owned());
    }
    let psk = read_hex32_file(&dir.join("dom.psk"))?;
    let server_x25519 = read_hex32_file(&dir.join("server.x25519"))?;
    let server_ed25519 = read_hex32_file(&dir.join("server.ed25519"))?;
    let expected_node = fields
        .get("server_node")
        .map(|text| staged_hex16(text))
        .transpose()
        .map_err(|e| format!("staged joined mesh server_node: {e}"))?;
    let (server_cred_hex, serial, issuer_kid, server_pub, ref_issuer) = staged_credential(
        &dir,
        &spec.domain,
        issuer_id,
        kid,
        ca_pub,
        &server_x25519,
        &server_ed25519,
        expected_node,
    )?;
    let server_node = node_id_from_pubkey(&server_pub);
    let issuer_hex = hex(&issuer_id);
    let psk_hex = hex(&psk[..]);
    let lines = format!(
        "key proto=mesh_ca dom={} kid={kid} epoch={epoch} pub={} issuer={issuer_hex}\n\
         key proto=mesh_peer dom={} !psk={psk_hex}\n\
         key proto=mesh_peer dom={} node={} rs={} !psk={psk_hex}\n\
         key proto=mesh_id role=server dom={} issuer={} kid={issuer_kid} serial={serial} cred={server_cred_hex} !priv={} !sign={}\n",
        spec.domain,
        hex(&ca_pub),
        spec.domain,
        spec.domain,
        hex(&server_node[..]),
        hex(&server_pub),
        spec.domain,
        hex(&ref_issuer),
        hex(&server_x25519[..]),
        hex(&server_ed25519[..]),
    );
    Ok(Some((hex(&ca_pub), lines, serial)))
}

fn staged_mesh_primary_lines(dom: &str, mesh: &StagedMeshIdentity) -> String {
    let psk = hex(&mesh.psk[..]);
    let issuer_hex = hex(&mesh.issuer_id);
    format!(
        "key proto=mesh_ca dom={dom} kid={} epoch={} pub={} issuer={issuer_hex}\n\
         key proto=mesh_peer dom={dom} !psk={psk}\n\
         key proto=mesh_peer dom={dom} node={} rs={} !psk={psk}\n\
         key proto=mesh_id role=server dom={dom} issuer={issuer_hex} kid={} serial={} cred={} !priv={} !sign={}\n",
        mesh.kid,
        mesh.epoch,
        hex(&mesh.ca_pub),
        hex(&mesh.server_node[..]),
        hex(&mesh.server_pub),
        mesh.server_issuer_kid,
        mesh.server_serial,
        mesh.server_cred_hex,
        hex(&mesh.server_x25519[..]),
        hex(&mesh.server_ed25519[..]),
    )
}

fn require_staged_authority(
    spec: &NodeSpec,
    paths: &GenesisPaths,
) -> Result<StagedMeshIdentity, String> {
    let dir = paths.resolve(&format!("/adm/mesh/{}", spec.domain));
    match staged_mesh_identity(spec, paths)? {
        Some(mesh) => Ok(mesh),
        None => Err(format!(
            "no canonical staged meshsetup authority state at {}; run `meshsetup create --domain {}` before genesis",
            dir.display(),
            spec.domain
        )),
    }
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
    let mesh = require_staged_authority(spec, paths)?;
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

    let recovery_secret = inputs
        .recovery
        .clone()
        .ok_or("scenario 1A requires a recovery passphrase")?;
    let recovery_path = paths.resolve("/cfg/r9/root-kid1.recovery");
    if let Some(parent) = recovery_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let root_pub_hex = hex(&mesh.ca_pub);
    let recovery_payload = format!(
        "kid={} issuer={} seed={}\npub={root_pub_hex}\n",
        mesh.kid,
        hex(&mesh.issuer_id),
        hex(&mesh.ca_seed[..]),
    );
    let recovery_record =
        seal_recovery_bundle(&recovery_secret, recovery_payload.as_bytes(), entropy, op_params)?;
    fs::write(&recovery_path, recovery_record)
        .map_err(|e| format!("{}: {e}", recovery_path.display()))?;

    patch_root_ca_pub(config_path, &root_pub_hex)?;

    Ok(GenesisReport {
        scenario: "1A",
        root_ca_pub: root_pub_hex,
        primary_seq,
        operator_seq: None,
        recovery_path: Some(recovery_path.to_string_lossy().into_owned()),
        crl_path: None,
        cert_serial: Some(mesh.server_serial),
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
    let mesh = require_staged_authority(spec, paths)?;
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
    Ok(GenesisReport {
        scenario: "1B",
        root_ca_pub: root_pub_hex,
        primary_seq,
        operator_seq: None,
        recovery_path: None,
        crl_path: None,
        cert_serial: Some(mesh.server_serial),
    })
}

// ---- join: canonical staged meshsetup identity; legacy enrollment files are rejected ----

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

fn write_config_scenario_join(
    spec: &NodeSpec,
    _config_path: &str,
    paths: &GenesisPaths,
    inputs: &GenesisInputs,
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
    _claim: &mut dyn EnrollClaim,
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
    let dir = paths.resolve(&format!("/adm/mesh/{dom}"));
    Err(format!(
        "r9-rebuild join consumes the staged canonical meshsetup identity at {}; run `meshsetup join --domain {dom}` before genesis",
        dir.display()
    ))
}

/// Runs key genesis for `spec` (scenarios 1A, 1B or 2) from canonical staged
/// meshsetup state. `config_path` is the configuration file to patch back for
/// 1A/1B; `params` seals the primary vault; `op_params` seals the encrypted
/// recovery bundle.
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
        write_config_scenario_1a(spec, config_path, paths, inputs, entropy, params, op_params)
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
/// `#c/platformseed` on the live root) or the boot passphrase on the console,
/// then seals the canonical staged meshsetup identity with production KDF
/// parameters. Called by `install` after the generation is staged and before
/// the pointer moves.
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

/// Callback slot retained for the installer API; canonical join consumes the
/// staged `meshsetup join` identity and never runs a claim exchange.
pub struct LiveClaim;

impl EnrollClaim for LiveClaim {
    fn claim(&mut self, _endpoint: &str, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
        Err("legacy claim exchange removed; run `meshsetup join` with canonical enrollment"
            .to_owned())
    }
}
