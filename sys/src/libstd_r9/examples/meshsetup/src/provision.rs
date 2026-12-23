//! Create, invite, and join operations over persistent mesh state.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MeshCert, RoaringSet,
    SignedCrlHeader, hash_auth_domain,
};
use crypto::crl::decode_crl;
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use crypto::userdir::{RowId, SignedUsersHeader, UserDirectory, UserRow, verify_signed};
use domctl::invite::{OfflineBundleParams, build_offline_bundle_invite};
use r9term_proto::qr_enroll::{QrEnrollmentInvite, parse_qr_uri, verify_offline_invite};
use zeroize::Zeroizing;

use crate::fsutil::{
    PUBLIC_MODE, SECRET_DIR_MODE, SECRET_MODE, ensure_dir, hex_encode, parse_hex32, read_bytes, read_hex32,
    read_text, write_atomic, write_hex32_secret_new, write_if_changed, write_secret_new,
};
use crate::state::{
    DEFAULT_DOMAIN, DEFAULT_EPOCH, DEFAULT_KID, DEFAULT_PORT, DEFAULT_UID, DEFAULT_USER,
    DEFAULT_USER_GROUPS, GROUP_LABELS, StateKind, StateMeta, client_meta_path, clients_dir,
    peer_cert_path, peers_dir, state_dir, state_path, validate_domain, validate_endpoint_address,
    validate_name, validate_port, vault_path, write_active_domain, write_state_meta,
};
use crate::{RandomSource, random32};

fn cert_hex(cert: &MeshCert) -> String {
    hex_encode(&cert.to_bytes())
}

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
        // Keep an existing public file byte-identical unless permissions differ.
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

fn max_serial_in_peers(root: &Path, domain: &str) -> Result<u32, String> {
    let dir = peers_dir(root, domain);
    let mut max = 0u32;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".cert") {
                continue;
            }
            let raw = read_bytes(&entry.path())?;
            let cert = MeshCert::from_bytes(&raw)
                .map_err(|e| format!("{}: {e:?}", entry.path().display()))?;
            max = max.max(cert.serial_id());
        }
    }
    Ok(max)
}

fn allocate_serial(root: &Path, domain: &str) -> Result<u32, String> {
    let max = max_serial_in_peers(root, domain)?;
    max.checked_add(1)
        .filter(|serial| *serial != 0)
        .ok_or_else(|| "certificate serial space exhausted".to_string())
}

fn write_peer_cert(root: &Path, domain: &str, cert: &MeshCert) -> Result<PathBuf, String> {
    let dir = peers_dir(root, domain);
    ensure_dir(&dir, SECRET_DIR_MODE)?;
    let node = hex_encode(&cert.node_id);
    let path = peer_cert_path(root, domain, &node);
    if path.exists() {
        let existing = MeshCert::from_bytes(&read_bytes(&path)?)
            .map_err(|e| format!("{}: {e:?}", path.display()))?;
        if existing.to_bytes() != cert.to_bytes() {
            return Err(format!("{}: existing certificate differs", path.display()));
        }
        let _ = write_if_changed(&path, &cert.to_bytes(), PUBLIC_MODE)?;
        return Ok(path);
    }
    write_atomic(&path, &cert.to_bytes(), PUBLIC_MODE)?;
    Ok(path)
}

fn ensure_directory_user(
    directory: &mut UserDirectory,
    user: &str,
    uid: u32,
    groups: u64,
) -> Result<bool, String> {
    validate_name(user)?;
    if uid == 0 || uid == u32::MAX {
        return Err("reserved uid".to_string());
    }
    let mut changed = false;
    match directory.name_of(uid) {
        Some(existing) if existing != user => {
            return Err(format!("uid {uid} is already named {existing}"));
        }
        Some(_) => {}
        None => {
            if directory.rows().iter().any(|row| row.name == user) {
                return Err(format!("user name {user} already has another uid"));
            }
            directory.add(UserRow {
                id: RowId::User(uid),
                name: user.to_string(),
                leader: String::new(),
                members: Vec::new(),
            })?;
            changed = true;
        }
    }
    for (bit, label) in GROUP_LABELS {
        if groups & (1u64 << bit) == 0 {
            continue;
        }
        let exists =
            directory.rows().iter().any(|row| matches!(row.id, RowId::Group(b) if b == bit));
        if !exists {
            if directory.rows().iter().any(|row| row.name == label) {
                return Err(format!("group name {label} already has another bit"));
            }
            directory.add(UserRow {
                id: RowId::Group(bit),
                name: label.to_string(),
                leader: String::new(),
                members: vec![user.to_string()],
            })?;
            changed = true;
        }
    }
    Ok(changed)
}

fn write_signed_users(
    root: &Path,
    domain: &str,
    ca_seed: &[u8; 32],
    kid: u16,
    seq: u64,
    body: &[u8],
) -> Result<(), String> {
    let dir = state_dir(root, domain);
    ensure_dir(&dir, SECRET_DIR_MODE)?;
    write_if_changed(&dir.join("users"), body, PUBLIC_MODE)?;
    let header = SignedUsersHeader::sign(&DalekEd25519, ca_seed, kid, seq, domain, body);
    write_if_changed(&dir.join("users.sig"), &header.to_bytes(), PUBLIC_MODE)?;
    Ok(())
}

fn parse_crl_sets(
    raw: &[u8],
    domain: &str,
    ca_pub: &[u8; 32],
    kid: u16,
) -> Result<(SignedCrlHeader, RoaringSet, RoaringSet), String> {
    let (header, serials, uids) = SignedCrlHeader::decode_and_verify(
        &DalekEd25519,
        raw,
        &hash_auth_domain(domain),
        0,
        |issuer| (issuer == kid).then_some(*ca_pub),
    )
    .map_err(|e| format!("CRL verification failed: {e:?}"))?;
    let serials = RoaringSet::from_bytes(serials).map_err(|e| format!("CRL serials: {e:?}"))?;
    let uids = RoaringSet::from_bytes(uids).map_err(|e| format!("CRL uids: {e:?}"))?;
    Ok((header, serials, uids))
}

fn write_next_crl(
    root: &Path,
    domain: &str,
    ca_seed: &[u8; 32],
    ca_pub: &[u8; 32],
    kid: u16,
) -> Result<Vec<u8>, String> {
    let path = state_path(root, domain, "revoked.roar");
    let raw = read_bytes(&path)?;
    let (header, serials, uids) = parse_crl_sets(&raw, domain, ca_pub, kid)?;
    let seq =
        header.crl_seq().checked_add(1).ok_or_else(|| "CRL sequence exhausted".to_string())?;
    let bytes = domctl::pack_crl_at(
        ca_seed,
        domain,
        kid,
        seq,
        header.min_valid_epoch(),
        header.current_epoch(),
        serials.values(),
        uids.values(),
    );
    write_if_changed(&path, &bytes, PUBLIC_MODE)?;
    Ok(bytes)
}

fn seal_user_vault(
    root: &Path,
    domain: &str,
    user: &str,
    user_seed: &[u8; 32],
    cert: &MeshCert,
    password: &[u8],
    random: &mut dyn RandomSource,
) -> Result<PathBuf, String> {
    if password.is_empty() {
        return Err("first user password must not be empty".to_string());
    }
    let path = vault_path(root, user);
    if let Some(parent) = path.parent() {
        ensure_dir(parent, SECRET_DIR_MODE)?;
    }
    let mut salt = [0u8; 16];
    random.fill(&mut salt)?;
    let mut nonce = [0u8; 12];
    random.fill(&mut nonce)?;
    let line = Zeroizing::new(format!(
        "key proto=mesh_id role=client dom={domain} !priv={} cert={}\n",
        hex_encode(user_seed),
        cert_hex(cert)
    ));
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
    pub first_uid: u32,
    pub first_groups: u64,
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
            first_groups: DEFAULT_USER_GROUPS,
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
    pub server_node: String,
    pub server_public_key: String,
    pub first_user: String,
    pub first_uid: u32,
    pub first_groups: u64,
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
    if params.first_uid == 0 || params.first_uid == u32::MAX {
        return Err("first user uid is reserved".to_string());
    }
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
    let state_file = state_path(root, domain, "state");
    let existing_meta = if state_file.exists() {
        let meta = crate::state::read_state_meta(root, domain)?;
        if meta.kind == StateKind::Joined {
            return Err(
                "existing joined domain state cannot be recreated as an authority".to_string()
            );
        }
        Some(meta)
    } else {
        None
    };
    let was_present = existing_meta.is_some();
    let vault_first_check = vault_path(root, &params.first_user);
    if existing_meta.is_none() && !vault_first_check.exists() && params.first_password.is_empty() {
        return Err("first user password is required".to_string());
    }

    let dir = state_dir(root, domain);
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

    let ca_seed = load_or_create_secret(&dir.join("ca.key"), random)?;
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    write_public_hex32(&dir.join("ca.pub"), &ca_pub)?;

    let _psk = load_or_create_secret(&dir.join("dom.psk"), random)?;
    let server_x25519 = load_or_create_secret(&dir.join("server.x25519"), random)?;
    let _server_ed25519 = load_or_create_secret(&dir.join("server.ed25519"), random)?;
    let server_pub = X25519.pubkey_from_secret(&server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    if let Some(meta) = &existing_meta
        && meta.server_node != server_node
    {
        return Err("existing server.x25519 does not match recorded server_node".to_string());
    }

    let server_cert_path = peer_cert_path(root, domain, &hex_encode(&server_node));
    if existing_meta.is_some() && !server_cert_path.exists() {
        return Err(format!("{}: missing existing server certificate", server_cert_path.display()));
    }
    let _server_cert = if server_cert_path.exists() {
        let cert = MeshCert::from_bytes(&read_bytes(&server_cert_path)?)
            .map_err(|e| format!("server certificate: {e:?}"))?;
        if cert.static_x25519_pub != server_pub
            || cert.node_id != server_node
            || cert.cert_flags != CertFlags::NODE
            || cert.principal_uid() != 0
        {
            return Err("existing server certificate does not match server identity".to_string());
        }
        cert
    } else {
        let serial = allocate_serial(root, domain)?;
        let cert = domctl::issue_cert(
            &ca_seed,
            domain,
            kid,
            &server_pub,
            serial,
            0,
            0,
            1,
            u16::MAX,
            CertFlags::NODE,
        );
        write_peer_cert(root, domain, &cert)?;
        cert
    };

    let (user, uid, groups) = if let Some(meta) = &existing_meta {
        (meta.user.clone(), meta.uid, meta.groups)
    } else {
        (params.first_user.clone(), params.first_uid, params.first_groups | DEFAULT_USER_GROUPS)
    };
    let first_node = match &existing_meta {
        Some(meta) => match meta.first_node {
            Some(node) => {
                let path = peer_cert_path(root, domain, &hex_encode(&node));
                if !path.exists() {
                    return Err(format!("{}: first-user certificate missing", path.display()));
                }
                Some(node)
            }
            None => return Err("existing state has no first-user node".to_string()),
        },
        None => {
            let user_seed = random32(random)?;
            let user_pub = X25519.pubkey_from_secret(&user_seed);
            let serial = allocate_serial(root, domain)?;
            let cert = domctl::issue_cert(
                &ca_seed,
                domain,
                kid,
                &user_pub,
                serial,
                uid,
                groups,
                1,
                u16::MAX,
                CertFlags::NODE | CertFlags::USER,
            );
            write_peer_cert(root, domain, &cert)?;
            let vault = vault_path(root, &user);
            if vault.exists() {
                check_vault_file(&vault)?;
            } else {
                seal_user_vault(
                    root,
                    domain,
                    &user,
                    &user_seed,
                    &cert,
                    &params.first_password,
                    random,
                )?;
            }
            Some(cert.node_id)
        }
    };

    let vault = vault_path(root, &user);
    if let Some(node) = first_node {
        let path = peer_cert_path(root, domain, &hex_encode(&node));
        if !path.exists() {
            return Err(format!("{}: first-user certificate missing", path.display()));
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

    // Users directory: build or re-sign only when contents change.
    let users_file = dir.join("users");
    let existing_directory = if users_file.exists() {
        UserDirectory::parse(&read_text(&users_file)?).map_err(|e| format!("users: {e}"))?
    } else {
        UserDirectory::new()
    };
    let mut directory = existing_directory.clone();
    let changed = ensure_directory_user(&mut directory, &user, uid, groups)?;
    let users_dir_exists = dir.join("users.sig").exists();
    if changed || !users_file.exists() || !users_dir_exists {
        let seq = if dir.join("users.sig").exists() {
            let header = SignedUsersHeader::decode(&read_bytes(&dir.join("users.sig"))?)
                .map_err(|e| format!("users.sig: {e}"))?;
            header.seq.checked_add(1).ok_or("users sequence exhausted".to_string())?
        } else {
            1
        };
        write_signed_users(root, domain, &ca_seed, kid, seq, directory.render().as_bytes())?;
    } else {
        // Existing signed directory must still verify; a tampered file fails.
        let _ = verify_signed(
            &DalekEd25519,
            &read_bytes(&dir.join("users.sig"))?,
            &read_bytes(&users_file)?,
            domain,
            0,
            |issuer| (issuer == kid).then_some(ca_pub),
        )
        .map_err(|e| format!("users.sig: {e}"))?;
    }

    let crl_path = dir.join("revoked.roar");
    if crl_path.exists() {
        let raw = read_bytes(&crl_path)?;
        let (_crl, header) = decode_crl(
            &raw,
            domain,
            &InlineAuthorityDir { root_kid: kid, root_ed25519_pub: ca_pub, delegated: None },
            0,
            0,
        )
        .map_err(|e| format!("CRL verification failed: {e:?}"))?;
        if header.current_epoch() == 0 {
            return Err("CRL publishes no epoch".to_string());
        }
    } else {
        let raw = domctl::pack_crl_at(&ca_seed, domain, kid, 1, 0, epoch, &[], &[]);
        write_atomic(&crl_path, &raw, PUBLIC_MODE)?;
    }

    let meta = StateMeta {
        kind: StateKind::Authority,
        domain: domain.clone(),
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

    // Verify the complete persisted state parses and agrees.
    let loaded = crate::state::load_state(root, domain)?;
    let failures = crate::runtime::validate_loaded_state(root, &loaded);
    if !failures.is_empty() {
        return Err(format!("created state failed validation: {}", failures.join("; ")));
    }

    Ok(CreateReport {
        domain: domain.clone(),
        kind: StateKind::Authority,
        ca_pub: hex_encode(&ca_pub),
        server_node: hex_encode(&server_node),
        server_public_key: hex_encode(&server_pub),
        first_user: user,
        first_uid: uid,
        first_groups: groups,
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
    pub user: Option<String>,
    pub uid: Option<u32>,
    pub groups: Option<u64>,
}

#[derive(Clone)]
pub struct Invitation {
    pub domain: String,
    pub client_name: String,
    pub user: String,
    pub uid: u32,
    pub groups_mask: u64,
    pub serial: u32,
    pub node_id: String,
    pub cert_path: String,
    /// Sensitive: the offline bundle embeds the domain PSK.
    pub qr_uri: String,
    pub sas_digits: u32,
    pub reused: bool,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation")
            .field("domain", &self.domain)
            .field("client_name", &self.client_name)
            .field("user", &self.user)
            .field("uid", &self.uid)
            .field("groups_mask", &self.groups_mask)
            .field("serial", &self.serial)
            .field("node_id", &self.node_id)
            .field("cert_path", &self.cert_path)
            .field("qr_uri", &"<sensitive r9enroll URI>")
            .field("sas_digits", &self.sas_digits)
            .field("reused", &self.reused)
            .finish()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_invitation_uri(
    domain: &str,
    label_user: &str,
    ca_kid: u16,
    ca_pub: &[u8; 32],
    user_cert: MeshCert,
    edge_cert: MeshCert,
    endpoint: &str,
    port: u16,
    psk: &[u8; 32],
) -> Result<(String, u32, u64), String> {
    let dial = format!("tcp!{endpoint}!{port}");
    let params = OfflineBundleParams {
        domain,
        label_user,
        ca_kid,
        ca_ed25519_pub: *ca_pub,
        user_cert,
        edge_cert,
        edge_dial: &dial,
        domain_psk: Some(*psk),
    };
    let summary =
        build_offline_bundle_invite(&params).map_err(|e| format!("offline bundle: {e}"))?;
    Ok((summary.qr_uri, summary.sas_digits, summary.groups_mask))
}

/// Add (or reissue without rotating state) a client certificate for the
/// client's public key. The Pi never sees or generates a client private key.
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
        let cert_raw = read_bytes(&peer_cert_path(root, &domain, &node_hex))?;
        let cert = MeshCert::from_bytes(&cert_raw)
            .map_err(|e| format!("{}: {e:?}", meta_path.display()))?;
        let (qr_uri, sas_digits, groups_mask) = build_invitation_uri(
            &domain,
            &meta.user,
            state.meta.kid,
            &state.ca_pub,
            cert,
            state.server_cert,
            &state.meta.endpoint,
            state.meta.port,
            &state.psk,
        )?;
        return Ok(Invitation {
            domain,
            client_name: meta.client.clone(),
            user: meta.user.clone(),
            uid: meta.uid,
            groups_mask,
            serial: meta.serial,
            node_id: node_hex.clone(),
            cert_path: format!("peers/{node_hex}.cert"),
            qr_uri,
            sas_digits,
            reused: true,
        });
    }

    // Refuse to reuse a key already enrolled as a client or the first user.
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
    if uid == 0 || uid == u32::MAX {
        return Err("client uid is reserved".to_string());
    }
    let groups = params.groups.unwrap_or(state.meta.groups);
    let mut directory = state.directory.clone();
    ensure_directory_user(&mut directory, &user, uid, groups)?;

    let serial = allocate_serial(root, &domain)?;
    let cert = domctl::issue_cert(
        ca_seed,
        &domain,
        state.meta.kid,
        &params.public_key,
        serial,
        uid,
        groups,
        1,
        u16::MAX,
        CertFlags::NODE | CertFlags::USER,
    );
    let crl = state.crl_checker()?;
    crate::state::verify_peer_cert(
        &cert,
        Some(&params.public_key),
        CertFlags::NODE | CertFlags::USER,
        &state,
        &crl,
    )
    .map_err(|e| format!("issued client certificate refused: {e}"))?;

    write_peer_cert(root, &domain, &cert)?;
    let body = directory.render();
    let next_seq = state
        .users_seq
        .checked_add(1)
        .ok_or_else(|| "users directory sequence exhausted".to_string())?;
    write_signed_users(root, &domain, ca_seed, state.meta.kid, next_seq, body.as_bytes())?;
    let _ = write_next_crl(root, &domain, ca_seed, &state.ca_pub, state.meta.kid)?;

    let clients = clients_dir(root, &domain);
    ensure_dir(&clients, SECRET_DIR_MODE)?;
    let client_meta = crate::state::ClientMeta {
        domain: domain.clone(),
        client: params.client_name.clone(),
        user: user.clone(),
        uid,
        groups,
        serial,
        node,
        cert: format!("peers/{node_hex}.cert"),
    };
    write_if_changed(&meta_path, client_meta.render().as_bytes(), PUBLIC_MODE)?;

    crate::runtime::project_runtime_files(root, &domain)?;
    let (qr_uri, sas_digits, groups_mask) = build_invitation_uri(
        &domain,
        &user,
        state.meta.kid,
        &state.ca_pub,
        cert,
        state.server_cert,
        &state.meta.endpoint,
        state.meta.port,
        &state.psk,
    )?;
    Ok(Invitation {
        domain,
        client_name: params.client_name.clone(),
        user,
        uid,
        groups_mask,
        serial,
        node_id: node_hex.clone(),
        cert_path: format!("peers/{node_hex}.cert"),
        qr_uri,
        sas_digits,
        reused: false,
    })
}

#[derive(Clone)]
pub struct OfflineInviteMaterial {
    pub domain: String,
    pub ca_kid: u16,
    pub ca_pub: [u8; 32],
    pub psk: Option<[u8; 32]>,
    pub user_cert: MeshCert,
    pub edge_cert: MeshCert,
    pub edge_dial: String,
    pub sas_digits: u32,
    pub groups_mask: u64,
}

impl std::fmt::Debug for OfflineInviteMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineInviteMaterial")
            .field("domain", &self.domain)
            .field("ca_kid", &self.ca_kid)
            .field("ca_pub", &hex_encode(&self.ca_pub))
            .field("psk", &self.psk.map(|_| "<redacted>"))
            .field("edge_dial", &self.edge_dial)
            .field("sas_digits", &self.sas_digits)
            .field("groups_mask", &self.groups_mask)
            .finish()
    }
}

/// Parse the frozen `R9QR1` offline bundle without introducing a second format.
pub fn parse_offline_invite(uri: &str) -> Result<OfflineInviteMaterial, String> {
    let parsed = parse_qr_uri(uri).map_err(|e| format!("offline invite: {e:?}"))?;
    match parsed {
        QrEnrollmentInvite::OfflineBundle {
            domain,
            ca_kid,
            ca_ed25519_pub,
            user_cert,
            edge_cert,
            edge_dial,
            sas_digits,
            domain_psk,
        } => Ok(OfflineInviteMaterial {
            domain,
            ca_kid,
            ca_pub: ca_ed25519_pub,
            psk: domain_psk,
            groups_mask: user_cert.groups_mask(),
            user_cert,
            edge_cert,
            edge_dial,
            sas_digits,
        }),
        QrEnrollmentInvite::OnlineTicket { .. } => {
            Err("join requires an offline R9QR1 bundle, not an online ticket".to_string())
        }
    }
}

#[derive(Clone)]
pub struct JoinParams {
    pub domain: String,
    pub ca_kid: u16,
    pub ca_pub: [u8; 32],
    pub psk: [u8; 32],
    pub crl: Vec<u8>,
    pub users: Vec<u8>,
    pub users_sig: Vec<u8>,
    pub server_x25519: [u8; 32],
    pub server_ed25519: Option<[u8; 32]>,
    pub server_cert: MeshCert,
    pub client_cert: Option<MeshCert>,
    pub client_x25519: Option<[u8; 32]>,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub offline_uri: Option<String>,
    pub expected_sas: Option<u32>,
    pub required_groups: u64,
    pub first_user: Option<String>,
    pub first_password: Vec<u8>,
}

impl std::fmt::Debug for JoinParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinParams")
            .field("domain", &self.domain)
            .field("ca_kid", &self.ca_kid)
            .field("ca_pub", &hex_encode(&self.ca_pub))
            .field("psk", &"<redacted>")
            .field("server_x25519", &"<redacted>")
            .field("server_ed25519", &"<redacted>")
            .field("client_x25519", &self.client_x25519.map(|_| "<redacted>"))
            .field("endpoint", &self.endpoint)
            .field("port", &self.port)
            .field("offline_uri", &self.offline_uri.as_ref().map(|_| "<sensitive>"))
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
    pub server_node: String,
    pub server_public_key: String,
    pub client_node: Option<String>,
    pub client_uid: u32,
    pub client_user: String,
    pub groups_mask: u64,
    pub group_names: Vec<String>,
    pub sas_digits: Option<u32>,
    pub users_seq: u64,
    pub crl_seq: u64,
    pub endpoint: String,
    pub port: u16,
    pub first_vault: bool,
}

#[allow(clippy::too_many_arguments)]
fn verify_joined_cert(
    cert: &MeshCert,
    required_flags: u8,
    expected_pub: Option<&[u8; 32]>,
    domain: &str,
    ca_kid: u16,
    ca_pub: &[u8; 32],
    crl: &crypto::cert::RoaringCrl,
    epoch: u16,
) -> Result<(), String> {
    if cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Err("certificate asserts AUTHORITY".to_string());
    }
    let authority =
        InlineAuthorityDir { root_kid: ca_kid, root_ed25519_pub: *ca_pub, delegated: None };
    cert.verify_chain(
        &DalekEd25519,
        crl,
        &authority,
        &hash_auth_domain(domain),
        required_flags,
        epoch,
        expected_pub,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

/// Install an authority-issued identity for a joined node. No local CA key is
/// ever created; supplied PSK, CRL, signed users and certificates are verified.
pub fn join_domain(
    root: &Path,
    params: &JoinParams,
    random: &mut dyn RandomSource,
    _now_unix: u64,
) -> Result<JoinReport, String> {
    let domain = &params.domain;
    validate_domain(domain)?;
    let endpoint = validate_endpoint_address(&params.endpoint)?;
    validate_port(params.port)?;
    if params.ca_kid == 0 {
        return Err("authority kid must be nonzero".to_string());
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

    let authority = InlineAuthorityDir {
        root_kid: params.ca_kid,
        root_ed25519_pub: params.ca_pub,
        delegated: None,
    };
    let (crl, header) = decode_crl(&params.crl, domain, &authority, 0, 0)
        .map_err(|e| format!("CRL refused: {e:?}"))?;
    if header.current_epoch() == 0 {
        return Err("CRL publishes no epoch".to_string());
    }
    let epoch = header.current_epoch();
    if header.issuer_key_id() != params.ca_kid {
        return Err("CRL issuer kid does not match authority".to_string());
    }
    let verified_users =
        verify_signed(&DalekEd25519, &params.users_sig, &params.users, domain, 0, |kid| {
            (kid == params.ca_kid).then_some(params.ca_pub)
        })
        .map_err(|e| format!("signed users directory refused: {e}"))?;
    let directory = verified_users.directory;
    let users_seq = verified_users.seq;

    let server_pub = X25519.pubkey_from_secret(&params.server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    if params.server_cert.cert_flags & CertFlags::USER != 0 {
        return Err("server certificate must be NODE-only".to_string());
    }
    verify_joined_cert(
        &params.server_cert,
        CertFlags::NODE,
        Some(&server_pub),
        domain,
        params.ca_kid,
        &params.ca_pub,
        &crl,
        epoch,
    )
    .map_err(|e| format!("server certificate refused: {e}"))?;
    if params.server_cert.node_id != server_node
        || params.server_cert.static_x25519_pub != server_pub
    {
        return Err("server certificate does not bind the server key".to_string());
    }

    let mut offline_material = None;
    if let Some(uri) = &params.offline_uri {
        let material = parse_offline_invite(uri)?;
        if material.domain != *domain
            || material.ca_kid != params.ca_kid
            || material.ca_pub != params.ca_pub
        {
            return Err("offline invite names another domain or authority".to_string());
        }
        if let Some(psk) = material.psk
            && psk != params.psk
        {
            return Err("offline invite carries a different domain PSK".to_string());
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
        let parsed = parse_qr_uri(uri).map_err(|e| format!("offline invite: {e:?}"))?;
        let verified = verify_offline_invite(&parsed, &crl, epoch)
            .map_err(|e| format!("offline invite certificates refused: {e:?}"))?;
        if material.user_cert.to_bytes() != verified.user_cert.to_bytes()
            || material.edge_cert.to_bytes() != verified.edge_cert.to_bytes()
        {
            return Err("offline invite certificate mismatch".to_string());
        }
        offline_material = Some(material);
    } else if params.expected_sas.is_some() {
        return Err("SAS verification requires an offline invite bundle".to_string());
    }

    let mut client_cert =
        params.client_cert.or_else(|| offline_material.as_ref().map(|m| m.user_cert));
    if params.required_groups != 0 && client_cert.is_none() {
        return Err("required groups cannot be verified without a client certificate".to_string());
    }
    if let Some(cert) = client_cert {
        if cert.cert_flags != (CertFlags::NODE | CertFlags::USER) {
            return Err("client certificate must be NODE|USER".to_string());
        }
        if let Some(seed) = &params.client_x25519 {
            let pubkey = X25519.pubkey_from_secret(seed);
            if pubkey != cert.static_x25519_pub {
                return Err("client certificate does not bind the client key".to_string());
            }
            verify_joined_cert(
                &cert,
                CertFlags::NODE | CertFlags::USER,
                Some(&pubkey),
                domain,
                params.ca_kid,
                &params.ca_pub,
                &crl,
                epoch,
            )
            .map_err(|e| format!("client certificate refused: {e}"))?;
        } else {
            verify_joined_cert(
                &cert,
                CertFlags::NODE | CertFlags::USER,
                None,
                domain,
                params.ca_kid,
                &params.ca_pub,
                &crl,
                epoch,
            )
            .map_err(|e| format!("client certificate refused: {e}"))?;
        }
        if params.required_groups != 0
            && cert.groups_mask() & params.required_groups != params.required_groups
        {
            return Err("client certificate lacks required groups".to_string());
        }
        let uid = cert.principal_uid();
        if uid == 0 || uid == u32::MAX {
            return Err("client certificate has a reserved uid".to_string());
        }
        if directory.name_of(uid).is_none() {
            return Err(format!("client uid {uid} has no signed directory entry"));
        }
        if let Some(expected_user) = &params.first_user
            && directory.name_of(uid) != Some(expected_user.as_str())
        {
            return Err("client certificate uid does not match the requested user".to_string());
        }
        // Keep the option value available for metadata/vault decisions.
        client_cert = Some(cert);
    }

    let mut first_vault = false;
    let (user, uid, groups, first_node) = match client_cert {
        Some(cert) => {
            let uid = cert.principal_uid();
            let user = params
                .first_user
                .clone()
                .or_else(|| directory.name_of(uid).map(str::to_string))
                .ok_or_else(|| "client uid has no directory name".to_string())?;
            validate_name(&user)?;
            if directory.name_of(uid) != Some(user.as_str()) {
                return Err("client certificate uid/name mismatch".to_string());
            }
            let groups = cert.groups_mask();
            if let Some(seed) = &params.client_x25519 {
                if params.first_password.is_empty() {
                    return Err("first user password is required for the joined vault".to_string());
                }
                seal_user_vault(root, domain, &user, seed, &cert, &params.first_password, random)?;
                first_vault = true;
            }
            (user, uid, groups, Some(cert.node_id))
        }
        None => {
            let row = directory
                .rows()
                .iter()
                .find(|row| matches!(row.id, RowId::User(_)))
                .ok_or_else(|| "joined users directory has no user row".to_string())?;
            let RowId::User(uid) = row.id else { unreachable!() };
            (row.name.clone(), uid, DEFAULT_USER_GROUPS, None)
        }
    };

    ensure_dir(&dir, SECRET_DIR_MODE)?;
    ensure_dir(&peers_dir(root, domain), SECRET_DIR_MODE)?;
    ensure_dir(&clients_dir(root, domain), SECRET_DIR_MODE)?;
    let ca_pub_path = dir.join("ca.pub");
    write_atomic(
        &ca_pub_path,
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
            crypto::mac::blake3_hash(&msg)
        }
    };
    write_hex32_secret_new(&dir.join("server.ed25519"), &server_sign)?;
    write_peer_cert(root, domain, &params.server_cert)?;
    if let Some(material) = &offline_material
        && material.edge_cert.node_id != server_node
    {
        write_peer_cert(root, domain, &material.edge_cert)?;
    }
    if let Some(cert) = &client_cert {
        write_peer_cert(root, domain, cert)?;
    }
    write_if_changed(&dir.join("users"), &params.users, PUBLIC_MODE)?;
    write_if_changed(&dir.join("users.sig"), &params.users_sig, PUBLIC_MODE)?;
    write_if_changed(&dir.join("revoked.roar"), &params.crl, PUBLIC_MODE)?;

    let meta = StateMeta {
        kind: StateKind::Joined,
        domain: domain.clone(),
        kid: params.ca_kid,
        epoch,
        endpoint,
        port: params.port,
        nic: params.nic.clone(),
        user: user.clone(),
        uid,
        groups,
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
    let group_names = directory.group_names(groups).into_iter().map(str::to_string).collect();
    Ok(JoinReport {
        domain: domain.clone(),
        ca_pub: hex_encode(&params.ca_pub),
        server_node: hex_encode(&server_node),
        server_public_key: hex_encode(&server_pub),
        client_node: client_cert.map(|c| hex_encode(&c.node_id)),
        client_uid: uid,
        client_user: user,
        groups_mask: groups,
        group_names,
        sas_digits: offline_material.as_ref().map(|m| m.sas_digits),
        users_seq,
        crl_seq: header.crl_seq(),
        endpoint: loaded.meta.endpoint.clone(),
        port: loaded.meta.port,
        first_vault,
    })
}
