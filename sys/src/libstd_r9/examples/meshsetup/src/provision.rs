//! Create, invite, and join operations over canonical mesh state.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState, Domain, IssuerId,
    KeyId, NodeId, ParsedCredential, Principal, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{blake3_hash, node_id_from_pubkey};
use r9term_proto::enrollment::{
    EnrollmentQr, EnrollmentTrust, ParsedBundle, QrKind, encode_bundle,
};
use zeroize::Zeroizing;

use crate::directory::Directory;
use crate::fsutil::{
    PUBLIC_MODE, SECRET_DIR_MODE, SECRET_MODE, create_new_synced, ensure_dir, hex_encode,
    parse_hex32, read_bytes, read_hex32, read_text, write_atomic, write_hex32_secret_new,
    write_if_changed, write_secret_new,
};
use crate::state::{
    CPU_ACCESS_GID, COMPUTE_GID, DEFAULT_DOMAIN, DEFAULT_EPOCH, DEFAULT_KID, DEFAULT_PORT,
    DEFAULT_UID, DEFAULT_USER, Groups, StateKind, StateMeta, client_meta_path, clients_dir,
    credential_node, peer_cred_path, peers_dir, root_pin, state_dir, validate_domain,
    validate_endpoint_address, validate_name, validate_port, vault_path, write_active_domain,
    write_peer_credential, write_state_meta,
};
use crate::{OsRandom, RandomSource, random32};

static COMPANION_SEQ: AtomicU64 = AtomicU64::new(0);

fn read_public_hex32_if_exists(path: &Path) -> Result<Option<[u8; 32]>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let value = parse_hex32(&read_text(path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(value))
}

fn write_public_hex32(path: &Path, value: &[u8; 32]) -> Result<(), String> {
    if let Some(existing) = read_public_hex32_if_exists(path)? {
        if existing != *value {
            return Err(format!("{}: existing value does not match", path.display()));
        }
        let text = format!("{}\n", hex_encode(value));
        write_if_changed(path, text.as_bytes(), PUBLIC_MODE)?;
        return Ok(());
    }
    let text = format!("{}\n", hex_encode(value));
    write_atomic(path, text.as_bytes(), PUBLIC_MODE)
}

fn load_or_create_secret(
    path: &Path,
    random: &mut dyn RandomSource,
) -> Result<Zeroizing<[u8; 32]>, String> {
    if path.exists() {
        let value = read_hex32(path)?;
        if value.iter().all(|&b| b == 0) {
            return Err(format!("{}: zero key material", path.display()));
        }
        return Ok(value);
    }
    let value = random32(random)?;
    write_hex32_secret_new(path, &value)?;
    Ok(value)
}

fn new_issuer_id(random: &mut dyn RandomSource) -> Result<[u8; 16], String> {
    loop {
        let material = random32(random)?;
        let mut id = [0u8; 16];
        id.copy_from_slice(&material[..16]);
        if id != [0u8; 16] {
            return Ok(id);
        }
    }
}

fn sign_direct_credential(
    domain: &str,
    issuer_id: [u8; 16],
    issuer_kid: u16,
    serial: u64,
    valid_from: u16,
    expires: u16,
    subject: Subject,
    static_x25519_pub: [u8; 32],
    beacon_signing_pub: [u8; 32],
    groups: &Groups,
    seed: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: Domain::from_name(domain),
            issuer_id: IssuerId::new(issuer_id).map_err(|_| "issuer id is zero")?,
            serial: Serial::new(serial).map_err(|_| "certificate serial is zero")?,
        },
        issuer_kid: KeyId::new(issuer_kid).map_err(|_| "issuer key id is zero")?,
        valid_from,
        expires,
        static_x25519_pub,
        beacon_signing_pub,
        subject,
    };
    let leaf = BundledCertificate::sign(fields, groups.inner(), seed)
        .map_err(|e| format!("issue credential: {e:?}"))?;
    ParsedCredential::new(leaf, None)
        .map_err(|e| format!("issue credential: {e:?}"))?
        .to_bytes()
        .map_err(|e| format!("issue credential: {e:?}"))
}

fn write_signed_users(
    root: &Path,
    domain: &str,
    pin: &RootPin,
    ca_seed: &[u8; 32],
    seq: u64,
    body: &[u8],
) -> Result<(), String> {
    let dir = state_dir(root, domain);
    ensure_dir(&dir, SECRET_DIR_MODE)?;
    let signature = directory::sign(pin, seq, body, ca_seed)
        .map_err(|e| format!("sign users directory: {e:?}"))?;
    write_if_changed(&dir.join("users"), body, PUBLIC_MODE)?;
    write_if_changed(&dir.join("users.sig"), &signature, PUBLIC_MODE)?;
    Ok(())
}

fn initial_crl(
    pin: &RootPin,
    ca_seed: &[u8; 32],
    seq: u64,
    epoch: u16,
) -> Result<Vec<u8>, String> {
    let empty = Groups::new();
    CrlFields { seq, min_valid_epoch: 0, current_epoch: epoch }
        .sign(pin, empty.inner(), &[], ca_seed)
        .map_err(|e| format!("sign CRL: {e:?}"))
}

fn publish_companion(dir: &Path, credential: &[u8]) -> Result<String, String> {
    ensure_dir(dir, SECRET_DIR_MODE)?;
    let digest = factotum::vault::identity::companion_basename(credential);
    let slot = dir.join(&digest);
    if slot.exists() {
        if read_bytes(&slot)? != credential {
            return Err(format!("{}: existing companion differs", slot.display()));
        }
        return Ok(digest);
    }
    let seq = COMPANION_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".companion.{}.{}", std::process::id(), seq));
    let _ = fs::remove_file(&tmp);
    create_new_synced(&tmp, credential, 0o400)?;
    let result = match fs::hard_link(&tmp, &slot) {
        Ok(()) => Ok(()),
        Err(error) => {
            if slot.exists() && read_bytes(&slot).is_ok_and(|existing| existing == credential) {
                Ok(())
            } else {
                Err(format!("{}: {error}", slot.display()))
            }
        }
    };
    let _ = fs::remove_file(&tmp);
    result.map(|()| digest)
}

fn seal_user_vault(
    root: &Path,
    domain: &str,
    user: &str,
    user_seed: &[u8; 32],
    user_sign_seed: &[u8; 32],
    credential: &[u8],
    password: &[u8],
    random: &mut dyn RandomSource,
) -> Result<PathBuf, String> {
    if password.is_empty() {
        return Err("first user password must not be empty".to_string());
    }
    let parsed = ParsedCredential::from_bytes(credential)
        .map_err(|e| format!("first-user credential: {e:?}"))?;
    let leaf = parsed.leaf();
    let Subject::User(uid) = leaf.fields.subject else {
        return Err("first-user credential must carry a named user".to_string());
    };
    let reference = leaf.fields.reference;
    if reference.domain != Domain::from_name(domain) {
        return Err("first-user credential names another domain".to_string());
    }
    let path = vault_path(root, user);
    let dir = path.parent().ok_or("vault path has no parent")?;
    ensure_dir(dir, SECRET_DIR_MODE)?;
    let digest = publish_companion(dir, credential)?;
    if leaf.fields.beacon_signing_pub() != Some(&DalekEd25519.pubkey_from_seed(user_sign_seed)) {
        return Err("first-user credential beacon key does not match the profile".to_string());
    }
    let line = Zeroizing::new(format!(
        "key proto=mesh_id dom={domain} uid={uid} issuer={} serial={} cred={digest} !priv={} !sign={}\n",
        reference.issuer_id,
        reference.serial,
        hex_encode(&user_seed[..]),
        hex_encode(&user_sign_seed[..])
    ));
    if path.exists() {
        return Err(format!("{}: already exists (refusing to overwrite)", path.display()));
    }
    let mut salt = [0u8; 16];
    random.fill(&mut salt)?;
    let mut nonce = [0u8; 12];
    random.fill(&mut nonce)?;
    let sealed =
        factotum::vault::seal(password, line.as_bytes(), factotum::vault::DEFAULT_KDF, salt, nonce)
            .map_err(|e| format!("seal user vault: {e}"))?;
    write_secret_new(&path, &sealed)?;
    Ok(path)
}

/// Add sealed factotum key lines (for example Wi-Fi credentials) to an
/// existing user's vault without changing its passphrase or mesh identity.
pub fn append_user_vault_secrets(
    root: &Path,
    user: &str,
    password: &[u8],
    lines: &[String],
    random: &mut dyn RandomSource,
) -> Result<(), String> {
    validate_name(user)?;
    if lines.is_empty() {
        return Ok(());
    }
    if password.is_empty() {
        return Err("vault passphrase must not be empty".to_string());
    }
    let path = vault_path(root, user);
    let raw = read_bytes(&path)?;
    let kdf = factotum::vault::vault_params(&raw)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let plaintext = factotum::vault::open(password, &raw)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = zeroize::Zeroizing::new(
        String::from_utf8(plaintext.bytes().to_vec())
            .map_err(|_| format!("{}: vault plaintext is not UTF-8", path.display()))?,
    );
    for line in lines {
        let trimmed = line.trim();
        if !trimmed.starts_with("key ")
            || trimmed.contains('\n')
            || trimmed.contains('\r')
            || trimmed.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
        {
            return Err("vault secret line must be one key ctl line".to_string());
        }
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(trimmed);
        text.push('\n');
    }
    let mut salt = [0u8; 16];
    random.fill(&mut salt)?;
    let mut nonce = [0u8; 12];
    random.fill(&mut nonce)?;
    let sealed = factotum::vault::seal(password, text.as_bytes(), kdf, salt, nonce)
        .map_err(|e| format!("seal user vault: {e}"))?;
    write_atomic(&path, &sealed, SECRET_MODE)?;
    Ok(())
}

fn check_vault_file(path: &Path) -> Result<(), String> {
    let raw = read_bytes(path)?;
    if !raw.starts_with(factotum::vault::MAGIC) {
        return Err(format!("{}: legacy or unknown vault magic rejected", path.display()));
    }
    let _ = factotum::vault::vault_params(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

#[derive(Clone)]
pub struct CreateParams {
    pub domain: String,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub first_user: String,
    pub first_uid: u64,
    pub first_groups: Groups,
    pub first_password: Vec<u8>,
    pub kid: u16,
    pub epoch: u16,
}

impl Default for CreateParams {
    fn default() -> Self {
        Self {
            domain: DEFAULT_DOMAIN.to_string(),
            endpoint: "127.0.0.1".to_string(),
            port: DEFAULT_PORT,
            nic: None,
            first_user: DEFAULT_USER.to_string(),
            first_uid: DEFAULT_UID,
            first_groups: crate::state::default_user_groups(),
            first_password: Vec::new(),
            kid: DEFAULT_KID,
            epoch: DEFAULT_EPOCH,
        }
    }
}

impl std::fmt::Debug for CreateParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateParams")
            .field("domain", &self.domain)
            .field("endpoint", &self.endpoint)
            .field("port", &self.port)
            .field("nic", &self.nic)
            .field("first_user", &self.first_user)
            .field("first_uid", &self.first_uid)
            .field("first_groups", &self.first_groups)
            .field("first_password", &"<redacted>")
            .field("kid", &self.kid)
            .field("epoch", &self.epoch)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateReport {
    pub domain: String,
    pub kind: StateKind,
    pub ca_pub: String,
    pub issuer_id: String,
    pub server_node: String,
    pub server_public_key: String,
    pub first_user: String,
    pub first_uid: u64,
    pub first_groups: Groups,
    pub first_node: Option<String>,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub created: bool,
}

/// Provision (or idempotently repair) an authority domain. Existing CA,
/// PSK, server identity, first-user identity and vault are reused verbatim.
pub fn create_domain(
    root: &Path,
    params: &CreateParams,
    random: &mut dyn RandomSource,
    _now_unix: u64,
) -> Result<CreateReport, String> {
    validate_domain(&params.domain)?;
    let endpoint = validate_endpoint_address(&params.endpoint)?;
    validate_port(params.port)?;
    validate_name(&params.first_user)?;
    Uid::new(params.first_uid).map_err(|_| "first user uid is reserved".to_string())?;
    if params.kid == 0 {
        return Err("authority kid must be nonzero".to_string());
    }
    if params.epoch == 0 {
        return Err("authority epoch must be nonzero".to_string());
    }
    if let Some(nic) = &params.nic
        && (nic.is_empty() || nic.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20))
    {
        return Err("invalid nic name".to_string());
    }
    let domain = &params.domain;
    let dir = state_dir(root, domain);
    let state_file = dir.join("state");
    let existing_meta = if state_file.exists() {
        let meta = crate::state::read_state_meta(root, domain)?;
        if meta.kind == StateKind::Joined {
            return Err(
                "existing joined domain state cannot be recreated as an authority".to_string()
            );
        }
        Some(meta)
    } else {
        if dir.exists()
            && ["ca.key", "ca.pub", "dom.psk", "revoked.roar", "users", "users.sig", "peers", "clients"]
                .iter()
                .any(|name| dir.join(name).exists())
        {
            return Err(format!(
                "{}: existing mesh state has no canonical state file; re-provision",
                dir.display()
            ));
        }
        None
    };
    let was_present = existing_meta.is_some();
    let vault_first_check = vault_path(root, &params.first_user);
    if existing_meta.is_none() && !vault_first_check.exists() && params.first_password.is_empty() {
        return Err("first user password is required".to_string());
    }

    ensure_dir(&dir, SECRET_DIR_MODE)?;
    ensure_dir(&peers_dir(root, domain), SECRET_DIR_MODE)?;
    ensure_dir(&clients_dir(root, domain), SECRET_DIR_MODE)?;
    if existing_meta.is_some() {
        for name in ["ca.key", "dom.psk", "server.x25519", "server.ed25519"] {
            if !dir.join(name).exists() {
                return Err(format!(
                    "{}: missing existing secret; refusing to rotate identity",
                    dir.join(name).display()
                ));
            }
        }
    }
    let kid = existing_meta.as_ref().map_or(params.kid, |meta| meta.kid);
    let epoch = existing_meta.as_ref().map_or(params.epoch, |meta| meta.epoch);
    let issuer_id = match &existing_meta {
        Some(meta) => meta.issuer_id,
        None => new_issuer_id(random)?,
    };

    let ca_seed = load_or_create_secret(&dir.join("ca.key"), random)?;
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    write_public_hex32(&dir.join("ca.pub"), &ca_pub)?;
    let pin = root_pin(domain, issuer_id, kid, ca_pub)?;

    let _psk = load_or_create_secret(&dir.join("dom.psk"), random)?;
    let server_x25519 = load_or_create_secret(&dir.join("server.x25519"), random)?;
    let server_ed25519 = load_or_create_secret(&dir.join("server.ed25519"), random)?;
    let server_pub = X25519.pubkey_from_secret(&server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    if let Some(meta) = &existing_meta
        && meta.server_node != server_node
    {
        return Err("existing server.x25519 does not match recorded server_node".to_string());
    }
    let server_node_hex = hex_encode(&server_node);
    let server_cred_path = peer_cred_path(root, domain, &server_node_hex);
    if existing_meta.is_some() && !server_cred_path.exists() {
        return Err(format!(
            "{}: missing existing server credential",
            server_cred_path.display()
        ));
    }
    if server_cred_path.exists() {
        let raw = read_bytes(&server_cred_path)?;
        let parsed = ParsedCredential::from_bytes(&raw)
            .map_err(|e| format!("server credential: {e:?}"))?;
        let leaf = parsed.leaf();
        if leaf.fields.subject != Subject::Node
            || leaf.fields.static_x25519_pub != server_pub
            || leaf.fields.node_id().0 != server_node
            || leaf.fields.beacon_signing_pub()
                != Some(&DalekEd25519.pubkey_from_seed(&server_ed25519))
            || leaf.fields.reference.issuer_id.as_bytes() != &issuer_id
            || leaf.fields.issuer_kid.get() != kid
        {
            return Err("existing server credential does not match server identity".to_string());
        }
    } else {
        let serial = crate::state::allocate_serial(root, domain)?;
        let credential = sign_direct_credential(
            domain,
            issuer_id,
            kid,
            serial,
            1,
            u16::MAX,
            Subject::Node,
            server_pub,
            DalekEd25519.pubkey_from_seed(&server_ed25519),
            &Groups::new(),
            &ca_seed,
        )?;
        write_peer_credential(root, domain, &credential)?;
    }

    let (user, uid, groups) = if let Some(meta) = &existing_meta {
        (meta.user.clone(), meta.uid, meta.groups.clone())
    } else {
        let mut groups = params.first_groups.clone();
        groups.insert(CPU_ACCESS_GID);
        groups.insert(COMPUTE_GID);
        (params.first_user.clone(), params.first_uid, groups)
    };
    let first_node = match &existing_meta {
        Some(meta) => match meta.first_node {
            Some(node) => {
                let path = peer_cred_path(root, domain, &hex_encode(&node));
                if !path.exists() {
                    return Err(format!("{}: first-user credential missing", path.display()));
                }
                Some(node)
            }
            None => return Err("existing state has no first-user node".to_string()),
        },
        None => {
            let user_seed = random32(random)?;
            let user_beacon_seed = random32(random)?;
            let user_pub = X25519.pubkey_from_secret(&user_seed);
            let serial = crate::state::allocate_serial(root, domain)?;
            let credential = sign_direct_credential(
                domain,
                issuer_id,
                kid,
                serial,
                1,
                u16::MAX,
                Subject::User(Uid::new(uid).map_err(|_| "reserved uid")?),
                user_pub,
                DalekEd25519.pubkey_from_seed(&user_beacon_seed),
                &groups,
                &ca_seed,
            )?;
            write_peer_credential(root, domain, &credential)?;
            let vault = vault_path(root, &user);
            if vault.exists() {
                check_vault_file(&vault)?;
            } else {
                seal_user_vault(
                    root,
                    domain,
                    &user,
                    &user_seed,
                    &user_beacon_seed,
                    &credential,
                    &params.first_password,
                    random,
                )?;
            }
            Some(credential_node(&credential)?)
        }
    };

    let vault = vault_path(root, &user);
    if let Some(node) = first_node {
        let path = peer_cred_path(root, domain, &hex_encode(&node));
        if !path.exists() {
            return Err(format!("{}: first-user credential missing", path.display()));
        }
        if vault.exists() {
            check_vault_file(&vault)?;
        } else if existing_meta.is_some() {
            return Err(format!(
                "{}: first-user vault missing; refusing to regenerate",
                vault.display()
            ));
        } else {
            return Err(format!("{}: first-user vault missing", vault.display()));
        }
    }

    let users_file = dir.join("users");
    let existing_directory = if users_file.exists() {
        Directory::parse(&read_text(&users_file)?).map_err(|e| format!("users: {e}"))?
    } else {
        Directory::default()
    };
    let mut new_directory = existing_directory.clone();
    let changed =
        new_directory.ensure_user(&user, Uid::new(uid).map_err(|_| "reserved uid")?, &groups)?;
    let users_dir_exists = dir.join("users.sig").exists();
    if changed || !users_file.exists() || !users_dir_exists {
        let seq = if users_dir_exists && users_file.exists() {
            let sig = read_bytes(&dir.join("users.sig"))?;
            let body = read_bytes(&users_file)?;
            let verified = VerifiedDirectory::verify(&sig, &body, &pin, 0)
                .map_err(|e| format!("users.sig: {e:?}"))?;
            verified.sequence().checked_add(1).ok_or("users sequence exhausted".to_string())?
        } else {
            1
        };
        let body = new_directory.render();
        write_signed_users(root, domain, &pin, &ca_seed, seq, body.as_bytes())?;
    } else {
        let _ = VerifiedDirectory::verify(
            &read_bytes(&dir.join("users.sig"))?,
            &read_bytes(&users_file)?,
            &pin,
            0,
        )
        .map_err(|e| format!("users.sig: {e:?}"))?;
    }

    let crl_path = dir.join("revoked.roar");
    if crl_path.exists() {
        let raw = read_bytes(&crl_path)?;
        let verified = VerifiedCrl::verify(&raw, &pin, crate::state::published_unix(&crl_path)?)
            .map_err(|e| format!("CRL verification failed: {e:?}"))?;
        if verified.fields().current_epoch == 0 {
            return Err("CRL publishes no epoch".to_string());
        }
    } else {
        let raw = initial_crl(&pin, &ca_seed, 1, epoch)?;
        write_atomic(&crl_path, &raw, PUBLIC_MODE)?;
    }

    let meta = StateMeta {
        kind: StateKind::Authority,
        domain: domain.clone(),
        issuer_id,
        kid,
        epoch,
        endpoint,
        port: params.port,
        nic: params.nic.clone(),
        user: user.clone(),
        uid,
        groups,
        first_node,
        first_vault: true,
        server_node,
    };
    write_state_meta(root, &meta)?;
    write_active_domain(root, domain)?;

    let loaded = crate::state::load_state(root, domain)?;
    let failures = crate::runtime::validate_loaded_state(root, &loaded);
    if !failures.is_empty() {
        return Err(format!("created state failed validation: {}", failures.join("; ")));
    }

    Ok(CreateReport {
        domain: domain.clone(),
        kind: StateKind::Authority,
        ca_pub: hex_encode(&ca_pub),
        issuer_id: hex_encode(&issuer_id),
        server_node: hex_encode(&server_node),
        server_public_key: hex_encode(&server_pub),
        first_user: user,
        first_uid: uid,
        first_groups: loaded.meta.groups.clone(),
        first_node: first_node.map(|n| hex_encode(&n)),
        endpoint: loaded.meta.endpoint.clone(),
        port: loaded.meta.port,
        nic: loaded.meta.nic.clone(),
        created: !was_present,
    })
}

#[derive(Clone, Debug)]
pub struct InviteParams {
    pub client_name: String,
    pub public_key: [u8; 32],
    /// Canonical issuer-signed beacon Ed25519 public key. When absent, a fresh
    /// valid key is bound for callers whose client never signs beacons.
    pub beacon_signing_public_key: Option<[u8; 32]>,
    pub user: Option<String>,
    pub uid: Option<u64>,
    pub groups: Option<Groups>,
}

#[derive(Clone)]
pub struct Invitation {
    pub domain: String,
    pub client_name: String,
    pub user: String,
    pub uid: u64,
    pub groups: Groups,
    pub serial: u64,
    pub node_id: String,
    pub credential_path: String,
    /// Sensitive: the enrollment QR/offline bundle grant a client credential.
    pub qr_uri: String,
    pub sas_digits: u32,
    /// Exact canonical `R9ENROL\0` offline file bytes.
    pub bundle: Vec<u8>,
    pub reused: bool,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation")
            .field("domain", &self.domain)
            .field("client_name", &self.client_name)
            .field("user", &self.user)
            .field("uid", &self.uid)
            .field("groups", &self.groups)
            .field("serial", &self.serial)
            .field("node_id", &self.node_id)
            .field("credential_path", &self.credential_path)
            .field("qr_uri", &"<sensitive r9enroll URI>")
            .field("sas_digits", &self.sas_digits)
            .field("bundle", &"<sensitive enrollment bundle>")
            .field("reused", &self.reused)
            .finish()
    }
}

fn build_offline_material(
    state: &crate::state::LoadedState,
    user_credential: &[u8],
) -> Result<(String, u32, Vec<u8>), String> {
    let pin = state.root_pin()?;
    let user = ParsedCredential::from_bytes(user_credential)
        .map_err(|e| format!("client credential: {e:?}"))?;
    let gateway = ParsedCredential::from_bytes(&state.server_cred)
        .map_err(|e| format!("server credential: {e:?}"))?;
    let bundle = encode_bundle(
        &pin,
        state.crl_fields.current_epoch,
        0,
        &user,
        &gateway,
        None,
    )
    .map_err(|e| format!("offline bundle: {e:?}"))?;
    let parsed = ParsedBundle::from_bytes(&bundle)
        .map_err(|e| format!("offline bundle: {e:?}"))?;
    let dial = format!("tcp!{}!{}", state.meta.endpoint, state.meta.port);
    let qr = EnrollmentQr::offline(pin, &state.meta.domain, &dial, &parsed)
        .map_err(|e| format!("offline QR: {e:?}"))?;
    let sas_digits = qr.sas_digits();
    Ok((qr.to_uri().to_string(), sas_digits, bundle))
}

/// Add (or reissue without rotating state) a client credential for the
/// client's public keys. The Pi never sees or generates a client private key.
pub fn invite_client(
    root: &Path,
    requested_domain: Option<&str>,
    params: &InviteParams,
    _now_unix: u64,
) -> Result<Invitation, String> {
    let domain = crate::state::resolve_domain(root, requested_domain)?;
    let state = crate::state::load_state(root, &domain)?;
    let ca_seed = state.authority()?;
    validate_name(&params.client_name)?;
    if params.public_key.iter().all(|&b| b == 0) {
        return Err("client public key is zero".to_string());
    }
    let node = node_id_from_pubkey(&params.public_key);
    let node_hex = hex_encode(&node);

    let meta_path = client_meta_path(root, &domain, &params.client_name);
    if meta_path.exists() {
        let meta = crate::state::ClientMeta::parse(&read_text(&meta_path)?)
            .map_err(|e| format!("{}: {e}", meta_path.display()))?;
        if meta.node != node {
            return Err(format!(
                "client {} is already enrolled with another public key",
                params.client_name
            ));
        }
        let raw = read_bytes(&peer_cred_path(root, &domain, &node_hex))?;
        let (parsed, groups, principal) =
            state.verify_credential_info(&raw, Some(&params.public_key), crate::now_unix())?;
        let Principal::User(_, uid) = principal else {
            return Err("stored client credential is not a named user".to_string());
        };
        if uid.get() != meta.uid
            || parsed.leaf().fields.reference.serial.get() != meta.serial
            || groups != meta.groups
            || state.directory.user_name(uid) != Some(meta.user.as_str())
        {
            return Err(format!(
                "client {} metadata does not match its stored credential",
                params.client_name
            ));
        }
        let (qr_uri, sas_digits, bundle) = build_offline_material(&state, &raw)?;
        return Ok(Invitation {
            domain,
            client_name: meta.client.clone(),
            user: meta.user.clone(),
            uid: meta.uid,
            groups: meta.groups,
            serial: meta.serial,
            node_id: node_hex.clone(),
            credential_path: format!("peers/{node_hex}.cred"),
            qr_uri,
            sas_digits,
            bundle,
            reused: true,
        });
    }

    if state.meta.first_node == Some(node) {
        return Err("client public key is already the first-user identity".to_string());
    }
    if let Some(existing) = state.clients.iter().find(|c| c.node == node) {
        return Err(format!("client public key is already enrolled as {}", existing.client));
    }
    if node_hex != hex_encode(&state.meta.server_node) && state.peers.contains_key(&node_hex) {
        return Err(format!("client public key is already enrolled as peer {node_hex}"));
    }

    let user = params.user.clone().unwrap_or_else(|| state.meta.user.clone());
    validate_name(&user)?;
    let uid = params.uid.unwrap_or(state.meta.uid);
    Uid::new(uid).map_err(|_| "client uid is reserved".to_string())?;
    let groups = params.groups.clone().unwrap_or_else(|| state.meta.groups.clone());
    let mut directory = state.directory.clone();
    let changed =
        directory.ensure_user(&user, Uid::new(uid).map_err(|_| "reserved uid")?, &groups)?;

    let beacon_signing_pub = match params.beacon_signing_public_key {
        Some(key) => {
            if key.iter().all(|&b| b == 0) {
                return Err("client beacon signing public key is zero".to_string());
            }
            key
        }
        None => {
            let seed = random32(&mut OsRandom)?;
            DalekEd25519.pubkey_from_seed(&seed)
        }
    };
    let serial = crate::state::allocate_serial(root, &domain)?;
    let credential = sign_direct_credential(
        &domain,
        state.meta.issuer_id,
        state.meta.kid,
        serial,
        1,
        u16::MAX,
        Subject::User(Uid::new(uid).map_err(|_| "reserved uid")?),
        params.public_key,
        beacon_signing_pub,
        &groups,
        ca_seed,
    )?;
    let _ = state.verify_credential(&credential, Some(&params.public_key), crate::now_unix())?;
    write_peer_credential(root, &domain, &credential)?;
    let body = if changed { directory.render().into_bytes() } else { state.users_body.clone() };
    let next_seq = state
        .users_seq
        .checked_add(1)
        .ok_or_else(|| "users directory sequence exhausted".to_string())?;
    let pin = state.root_pin()?;
    write_signed_users(root, &domain, &pin, ca_seed, next_seq, &body)?;

    let clients = clients_dir(root, &domain);
    ensure_dir(&clients, SECRET_DIR_MODE)?;
    let client_meta = crate::state::ClientMeta {
        domain: domain.clone(),
        client: params.client_name.clone(),
        user: user.clone(),
        uid,
        groups: groups.clone(),
        serial,
        node,
        cred: format!("peers/{node_hex}.cred"),
    };
    write_if_changed(&meta_path, client_meta.render().as_bytes(), PUBLIC_MODE)?;

    crate::runtime::project_runtime_files(root, &domain)?;
    let reloaded = crate::state::load_state(root, &domain)?;
    let (qr_uri, sas_digits, bundle) = build_offline_material(&reloaded, &credential)?;
    Ok(Invitation {
        domain,
        client_name: params.client_name.clone(),
        user,
        uid,
        groups,
        serial,
        node_id: node_hex.clone(),
        credential_path: format!("peers/{node_hex}.cred"),
        qr_uri,
        sas_digits,
        bundle,
        reused: false,
    })
}

struct NoRevocations(Domain);

impl crypto::identity::Revocations for NoRevocations {
    fn domain(&self) -> Domain {
        self.0
    }
    fn min_valid_epoch(&self) -> u16 {
        0
    }
    fn is_certificate_revoked(&self, _reference: CertificateRef) -> bool {
        false
    }
    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

#[derive(Clone)]
pub struct OfflineInviteMaterial {
    pub domain: String,
    pub root_issuer: [u8; 16],
    pub root_kid: u16,
    pub root_ed25519_pub: [u8; 32],
    pub gateway: String,
    pub user_cred: Vec<u8>,
    pub gateway_cred: Vec<u8>,
    pub sas_digits: u32,
    pub groups: Groups,
    pub uid: u64,
    pub serial: u64,
}

impl std::fmt::Debug for OfflineInviteMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineInviteMaterial")
            .field("domain", &self.domain)
            .field("root_issuer", &hex_encode(&self.root_issuer))
            .field("root_kid", &self.root_kid)
            .field("root_ed25519_pub", &hex_encode(&self.root_ed25519_pub))
            .field("gateway", &self.gateway)
            .field("user_cred", &"<sensitive credential>")
            .field("gateway_cred", &"<sensitive credential>")
            .field("sas_digits", &self.sas_digits)
            .field("groups", &self.groups)
            .field("uid", &self.uid)
            .field("serial", &self.serial)
            .finish()
    }
}

/// Parse a canonical `r9enroll://` offline verification QR and the exact
/// `R9ENROL\0` offline file it commits to. Chain verification under trusted
/// CRL state still happens in [`join_domain`].
pub fn parse_offline_invite(
    qr_uri: &str,
    bundle: &[u8],
) -> Result<OfflineInviteMaterial, String> {
    let qr = EnrollmentQr::from_uri(qr_uri.trim())
        .map_err(|e| format!("offline invite QR: {e:?}"))?;
    let QrKind::OfflineFile { .. } = qr.kind() else {
        return Err("join requires an offline verification QR, not an online ticket".to_string());
    };
    qr.check_file_commitment(bundle).map_err(|e| format!("offline invite: {e:?}"))?;
    let parsed =
        ParsedBundle::from_bytes(bundle).map_err(|e| format!("offline invite file: {e:?}"))?;
    let anchor = *qr.anchor();
    if parsed.root() != &anchor {
        return Err("offline invite file anchor does not match verification QR".to_string());
    }
    let (user_cred, gateway_cred) = parsed.credential_bytes();
    let user = parsed.user_credential();
    let ignored = NoRevocations(anchor.domain);
    let epoch = parsed.epoch();
    let verified = user
        .verify(&anchor, &user.leaf().fields.static_x25519_pub, epoch, &ignored)
        .map_err(|e| format!("offline invite user credential: {e:?}"))?;
    let Principal::User(_, uid) = verified.principal() else {
        return Err("offline invite user credential is not a named user".to_string());
    };
    let groups = Groups::from_idset(verified.granted_groups().clone());
    Ok(OfflineInviteMaterial {
        domain: qr.domain().to_string(),
        root_issuer: *anchor.key.issuer_id.as_bytes(),
        root_kid: anchor.key.kid.get(),
        root_ed25519_pub: anchor.key.ed25519_pub,
        gateway: qr.gateway().to_string(),
        user_cred: user_cred.to_vec(),
        gateway_cred: gateway_cred.to_vec(),
        sas_digits: qr.sas_digits(),
        groups,
        uid: uid.get(),
        serial: verified.leaf().fields.reference.serial.get(),
    })
}

#[derive(Clone)]
pub struct JoinParams {
    pub domain: String,
    pub root_issuer: [u8; 16],
    pub ca_kid: u16,
    pub ca_pub: [u8; 32],
    pub psk: [u8; 32],
    pub crl: Vec<u8>,
    pub crl_published_unix: u64,
    pub users: Vec<u8>,
    pub users_sig: Vec<u8>,
    pub server_x25519: [u8; 32],
    pub server_ed25519: Option<[u8; 32]>,
    pub server_credential: Vec<u8>,
    pub client_credential: Option<Vec<u8>>,
    pub client_x25519: Option<[u8; 32]>,
    pub client_sign: Option<[u8; 32]>,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub offline_bundle: Option<Vec<u8>>,
    pub qr_uri: Option<String>,
    pub expected_sas: Option<u32>,
    pub required_groups: Groups,
    pub first_user: Option<String>,
    pub first_password: Vec<u8>,
}

impl std::fmt::Debug for JoinParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinParams")
            .field("domain", &self.domain)
            .field("root_issuer", &hex_encode(&self.root_issuer))
            .field("ca_kid", &self.ca_kid)
            .field("ca_pub", &hex_encode(&self.ca_pub))
            .field("psk", &"<redacted>")
            .field("server_x25519", &"<redacted>")
            .field("server_ed25519", &"<redacted>")
            .field("client_x25519", &self.client_x25519.map(|_| "<redacted>"))
            .field("client_sign", &self.client_sign.map(|_| "<redacted>"))
            .field("endpoint", &self.endpoint)
            .field("port", &self.port)
            .field("offline_bundle", &self.offline_bundle.as_ref().map(|_| "<sensitive>"))
            .field("qr_uri", &self.qr_uri.as_ref().map(|_| "<sensitive>"))
            .field("expected_sas", &self.expected_sas)
            .field("required_groups", &self.required_groups)
            .field("first_user", &self.first_user)
            .field("first_password", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JoinReport {
    pub domain: String,
    pub ca_pub: String,
    pub root_issuer: String,
    pub server_node: String,
    pub server_public_key: String,
    pub client_node: Option<String>,
    pub client_uid: u64,
    pub client_user: String,
    pub groups: Groups,
    pub group_names: Vec<String>,
    pub sas_digits: Option<u32>,
    pub users_seq: u64,
    pub crl_seq: u64,
    pub endpoint: String,
    pub port: u16,
    pub first_vault: bool,
}

struct CredentialInfo {
    _parsed: ParsedCredential,
    groups: Groups,
    principal: Principal,
    serial: u64,
}

fn verify_credential(
    raw: &[u8],
    pin: &RootPin,
    expected_pub: Option<&[u8; 32]>,
    epoch: u16,
    revocations: &impl crypto::identity::Revocations,
) -> Result<CredentialInfo, String> {
    let parsed =
        ParsedCredential::from_bytes(raw).map_err(|e| format!("credential: {e:?}"))?;
    let pubkey = expected_pub.copied().unwrap_or(parsed.leaf().fields.static_x25519_pub);
    let verified = parsed
        .verify(pin, &pubkey, epoch, revocations)
        .map_err(|e| format!("credential refused: {e:?}"))?;
    Ok(CredentialInfo {
        groups: Groups::from_idset(verified.granted_groups().clone()),
        principal: verified.principal(),
        serial: verified.leaf().fields.reference.serial.get(),
        _parsed: parsed,
    })
}

/// Install an authority-issued identity for a joined node. No local CA key is
/// ever created; supplied PSK, CRL, directory and canonical credentials are verified.
pub fn join_domain(
    root: &Path,
    params: &JoinParams,
    random: &mut dyn RandomSource,
    now_unix: u64,
) -> Result<JoinReport, String> {
    let domain = &params.domain;
    validate_domain(domain)?;
    let endpoint = validate_endpoint_address(&params.endpoint)?;
    validate_port(params.port)?;
    if params.ca_kid == 0 {
        return Err("authority kid must be nonzero".to_string());
    }
    if params.root_issuer == [0u8; 16] {
        return Err("root issuer id must be nonzero".to_string());
    }
    if params.psk.iter().all(|&b| b == 0) {
        return Err("domain PSK is zero".to_string());
    }
    if params.server_x25519.iter().all(|&b| b == 0) {
        return Err("server key is zero".to_string());
    }
    if params.server_ed25519.is_some_and(|seed| seed.iter().all(|&b| b == 0)) {
        return Err("server signing key is zero".to_string());
    }
    if params.client_sign.is_some_and(|seed| seed.iter().all(|&b| b == 0)) {
        return Err("client signing key is zero".to_string());
    }
    if params.client_x25519.is_some_and(|seed| seed.iter().all(|&b| b == 0)) {
        return Err("client key is zero".to_string());
    }
    if let Some(nic) = &params.nic
        && (nic.is_empty() || nic.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20))
    {
        return Err("invalid nic name".to_string());
    }
    let dir = state_dir(root, domain);
    if dir.join("state").exists() || dir.join("ca.key").exists() {
        return Err(format!("state for {domain} already exists; join refuses to overwrite"));
    }
    if dir.exists()
        && ["revoked.roar", "users", "users.sig", "peers", "clients"]
            .iter()
            .any(|name| dir.join(name).exists())
    {
        return Err(format!(
            "{}: existing mesh state has no canonical state file; re-provision",
            dir.display()
        ));
    }

    let pin = root_pin(domain, params.root_issuer, params.ca_kid, params.ca_pub)?;
    let verified_crl = VerifiedCrl::verify(&params.crl, &pin, params.crl_published_unix)
        .map_err(|e| format!("CRL refused: {e:?}"))?;
    let mut crl_state = CrlState::default();
    crl_state
        .publish(verified_crl, now_unix)
        .map_err(|e| format!("CRL refused: {e:?}"))?;
    let epoch = crl_state
        .fresh(now_unix)
        .map_err(|e| format!("CRL refused: {e:?}"))?
        .fields()
        .current_epoch;

    let verified_users = VerifiedDirectory::verify(&params.users_sig, &params.users, &pin, 0)
        .map_err(|e| format!("signed users directory refused: {e:?}"))?;
    let users_seq = verified_users.sequence();
    let directory = Directory::parse(
        std::str::from_utf8(&params.users).map_err(|_| "users: not UTF-8".to_string())?,
    )?;

    let fresh = crl_state.fresh(now_unix).map_err(|e| format!("CRL refused: {e:?}"))?;
    let server_pub = X25519.pubkey_from_secret(&params.server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    let server_info =
        verify_credential(&params.server_credential, &pin, Some(&server_pub), epoch, &fresh)
            .map_err(|e| format!("server credential refused: {e}"))?;
    if server_info.principal != Principal::Node(Domain::from_name(domain), NodeId(server_node)) {
        return Err("server credential must be a NODE-only credential".to_string());
    }

    let mut offline_material = None;
    let mut bundle_user_cred: Option<Vec<u8>> = None;
    let mut bundle_gateway_cred: Option<Vec<u8>> = None;
    if params.offline_bundle.is_some() || params.qr_uri.is_some() {
        let Some(qr_uri) = params.qr_uri.as_deref() else {
            return Err("join offline bundle requires its verification QR".to_string());
        };
        let Some(bundle_bytes) = params.offline_bundle.as_deref() else {
            return Err("join verification QR requires the offline bundle file".to_string());
        };
        let material = parse_offline_invite(qr_uri, bundle_bytes)?;
        if material.domain != *domain
            || material.root_issuer != params.root_issuer
            || material.root_kid != params.ca_kid
            || material.root_ed25519_pub != params.ca_pub
        {
            return Err("offline invite names another domain or authority".to_string());
        }
        let expected_sas = params
            .expected_sas
            .ok_or_else(|| "join with an offline invite requires --sas to verify".to_string())?;
        if material.sas_digits != expected_sas {
            return Err(format!(
                "SAS mismatch: expected {:06}, invite has {:06}",
                expected_sas, material.sas_digits
            ));
        }
        let qr = EnrollmentQr::from_uri(qr_uri.trim())
            .map_err(|e| format!("offline invite QR: {e:?}"))?;
        let parsed_bundle = ParsedBundle::from_bytes(bundle_bytes)
            .map_err(|e| format!("offline invite file: {e:?}"))?;
        let user_pub = match params.client_x25519 {
            Some(seed) => X25519.pubkey_from_secret(&seed),
            None => parsed_bundle.user_credential().leaf().fields.static_x25519_pub,
        };
        let trust = EnrollmentTrust {
            pin: &pin,
            crl: &crl_state,
            now_unix,
            epoch_floor: 0,
            user_x25519_pub: &user_pub,
        };
        let verified = parsed_bundle
            .verify_offline(&qr, &trust)
            .map_err(|e| format!("offline invite refused: {e:?}"))?;
        let (user, gateway) = verified.credential_bytes();
        bundle_user_cred = Some(user.to_vec());
        bundle_gateway_cred = Some(gateway.to_vec());
        offline_material = Some(material);
    } else if params.expected_sas.is_some() {
        return Err("SAS verification requires an offline enrollment bundle and QR".to_string());
    }

    let client_cred_bytes = bundle_user_cred.or_else(|| params.client_credential.clone());
    let client_pub = params.client_x25519.map(|seed| X25519.pubkey_from_secret(&seed));
    if params.client_x25519.is_some() && client_cred_bytes.is_none() {
        return Err("join client key requires a client credential".to_string());
    }
    let mut client_groups = None;
    if let Some(raw) = &client_cred_bytes {
        let verified =
            verify_credential(raw, &pin, client_pub.as_ref(), epoch, &fresh)
                .map_err(|e| format!("client credential refused: {e}"))?;
        let Principal::User(_, uid) = verified.principal else {
            return Err("client credential must carry a NAMED USER".to_string());
        };
        if !params.required_groups.difference(&verified.groups).is_empty() {
            return Err("client credential lacks required groups".to_string());
        }
        if directory.user_name(uid).is_none() {
            return Err(format!("client uid {uid} has no signed directory entry"));
        }
        if let Some(expected_user) = &params.first_user
            && directory.user_name(uid) != Some(expected_user.as_str())
        {
            return Err("client credential uid does not match the requested user".to_string());
        }
        let _ = verified.serial;
        client_groups = Some(verified.groups);
    } else if !params.required_groups.is_empty() {
        return Err("required groups cannot be verified without a client credential".to_string());
    }

    let mut first_vault = false;
    let (user, uid, groups, first_node) = match (&client_cred_bytes, &client_groups) {
        (Some(raw), Some(groups)) => {
            let info = verify_credential(raw, &pin, client_pub.as_ref(), epoch, &fresh)
                .map_err(|e| format!("client credential refused: {e}"))?;
            let Principal::User(_, uid) = info.principal else {
                return Err("client credential must carry a NAMED USER".to_string());
            };
            let user = params
                .first_user
                .clone()
                .or_else(|| directory.user_name(uid).map(str::to_string))
                .ok_or_else(|| "client uid has no directory name".to_string())?;
            validate_name(&user)?;
            if directory.user_name(uid) != Some(user.as_str()) {
                return Err("client credential uid/name mismatch".to_string());
            }
            if let Some(seed) = &params.client_x25519 {
                if params.first_password.is_empty() {
                    return Err("first user password is required for the joined vault".to_string());
                }
                let sign_seed = params
                    .client_sign
                    .as_ref()
                    .ok_or("joined vault requires the canonical client signing key")?;
                seal_user_vault(
                    root,
                    domain,
                    &user,
                    seed,
                    sign_seed,
                    raw,
                    &params.first_password,
                    random,
                )?;
                first_vault = true;
            }
            (user, uid.get(), groups.clone(), Some(credential_node(raw)?))
        }
        _ => {
            let (uid, name) = directory
                .first_user()
                .ok_or_else(|| "joined users directory has no user row".to_string())?;
            (name.to_string(), uid.get(), crate::state::default_user_groups(), None)
        }
    };

    ensure_dir(&dir, SECRET_DIR_MODE)?;
    ensure_dir(&peers_dir(root, domain), SECRET_DIR_MODE)?;
    ensure_dir(&clients_dir(root, domain), SECRET_DIR_MODE)?;
    write_atomic(
        &dir.join("ca.pub"),
        format!("{}\n", hex_encode(&params.ca_pub)).as_bytes(),
        PUBLIC_MODE,
    )?;
    if dir.join("ca.key").exists() {
        return Err("join must not retain a local ca.key".to_string());
    }
    write_hex32_secret_new(&dir.join("dom.psk"), &params.psk)?;
    write_hex32_secret_new(&dir.join("server.x25519"), &params.server_x25519)?;
    let server_sign = match &params.server_ed25519 {
        Some(seed) => *seed,
        None => {
            let mut msg = Vec::with_capacity(24 + 32);
            msg.extend_from_slice(b"r9 meshsetup join sign\0");
            msg.extend_from_slice(&params.server_x25519);
            blake3_hash(&msg)
        }
    };
    write_hex32_secret_new(&dir.join("server.ed25519"), &server_sign)?;
    write_peer_credential(root, domain, &params.server_credential)?;
    if let Some(gateway) = &bundle_gateway_cred {
        let gateway_node = credential_node(gateway)?;
        if gateway_node != server_node {
            write_peer_credential(root, domain, gateway)?;
        }
    }
    if let Some(raw) = &client_cred_bytes {
        write_peer_credential(root, domain, raw)?;
    }
    write_if_changed(&dir.join("users"), &params.users, PUBLIC_MODE)?;
    write_if_changed(&dir.join("users.sig"), &params.users_sig, PUBLIC_MODE)?;
    write_if_changed(&dir.join("revoked.roar"), &params.crl, PUBLIC_MODE)?;

    let meta = StateMeta {
        kind: StateKind::Joined,
        domain: domain.clone(),
        issuer_id: params.root_issuer,
        kid: params.ca_kid,
        epoch,
        endpoint,
        port: params.port,
        nic: params.nic.clone(),
        user: user.clone(),
        uid,
        groups: groups.clone(),
        first_node,
        first_vault,
        server_node,
    };
    write_state_meta(root, &meta)?;
    write_active_domain(root, domain)?;

    let loaded = crate::state::load_state(root, domain)?;
    let failures = crate::runtime::validate_loaded_state(root, &loaded);
    if !failures.is_empty() {
        return Err(format!("joined state failed validation: {}", failures.join("; ")));
    }
    let group_names = directory.group_names(&groups);
    Ok(JoinReport {
        domain: domain.clone(),
        ca_pub: hex_encode(&params.ca_pub),
        root_issuer: hex_encode(&params.root_issuer),
        server_node: hex_encode(&server_node),
        server_public_key: hex_encode(&server_pub),
        client_node: client_cred_bytes
            .as_ref()
            .map(|raw| credential_node(raw).map(|node| hex_encode(&node)))
            .transpose()?,
        client_uid: uid,
        client_user: user,
        groups,
        group_names,
        sas_digits: offline_material.as_ref().map(|m| m.sas_digits),
        users_seq,
        crl_seq: loaded.crl_fields.seq,
        endpoint: loaded.meta.endpoint.clone(),
        port: loaded.meta.port,
        first_vault,
    })
}
