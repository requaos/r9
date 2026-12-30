//! Persistent `/adm/mesh/<domain>/` layout, canonical metadata, and validation.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use crypto::identity::{
    AuthorityKey, CrlFields, CrlState, Domain, IssuerId, KeyId, ParsedCredential, RootPin, Serial,
    Subject, Uid, VerifiedCrl,
};
use crypto::identity::directory::VerifiedDirectory;
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;
use ds::idset64::IdSet64;
use zeroize::Zeroizing;

use crate::directory::{Directory, valid_name};
use crate::fsutil::{
    PUBLIC_MODE, hex_encode, parse_hex16, parse_hex32, read_bytes, read_hex32, read_text,
    root_path, write_atomic, write_if_changed,
};

pub const DEFAULT_DOMAIN: &str = "glenda.r9";
pub const DEFAULT_USER: &str = "glenda";
pub const DEFAULT_UID: u64 = 1000;
pub const DEFAULT_PORT: u16 = 17010;
pub const DEFAULT_KID: u16 = 1;
pub const DEFAULT_EPOCH: u16 = 1;
pub const DEFAULT_FACTOTUM_RPC: &str = "/mnt/factotum/rpc";
pub const DEFAULT_SERVICE_PROFILE: &str = "cpu";

pub const CPU_ACCESS_GID: u64 = 0;
pub const COMPUTE_GID: u64 = 1;
pub const IMPORT_GID: u64 = 4;
pub const GROUP_LABELS: [(u64, &str); 3] =
    [(CPU_ACCESS_GID, "cpu_access"), (COMPUTE_GID, "compute"), (IMPORT_GID, "import")];

pub fn group_label(gid: u64) -> String {
    GROUP_LABELS
        .iter()
        .find_map(|(id, label)| (*id == gid).then_some((*label).to_string()))
        .unwrap_or_else(|| format!("g{gid}"))
}

#[derive(Clone, Default)]
pub struct Groups {
    inner: IdSet64,
}

impl Groups {
    pub fn new() -> Self {
        Self { inner: IdSet64::new() }
    }

    pub fn insert(&mut self, gid: u64) -> bool {
        self.inner.insert(gid)
    }

    pub fn contains(&self, gid: u64) -> bool {
        self.inner.contains(gid)
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.inner.iter()
    }

    pub fn difference(&self, other: &Self) -> Self {
        Self { inner: self.inner.difference(&other.inner) }
    }

    pub(crate) fn inner(&self) -> &IdSet64 {
        &self.inner
    }

    pub(crate) fn from_idset(inner: IdSet64) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for Groups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.inner.iter()).finish()
    }
}

impl PartialEq for Groups {
    fn eq(&self, other: &Self) -> bool {
        self.inner.iter().eq(other.inner.iter())
    }
}

impl Eq for Groups {}

impl From<IdSet64> for Groups {
    fn from(inner: IdSet64) -> Self {
        Self { inner }
    }
}

pub fn default_user_groups() -> Groups {
    let mut groups = Groups::new();
    groups.insert(CPU_ACCESS_GID);
    groups.insert(COMPUTE_GID);
    groups
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StateKind {
    Authority,
    Joined,
}

impl StateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authority => "authority",
            Self::Joined => "joined",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "authority" => Ok(Self::Authority),
            "joined" => Ok(Self::Joined),
            other => Err(format!("unknown state kind {other:?}")),
        }
    }
}

pub fn validate_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty() || domain.len() > 255 {
        return Err("domain must be 1..=255 bytes".to_string());
    }
    if domain == "." || domain == ".." {
        return Err(format!("invalid domain {domain:?}"));
    }
    if domain.bytes().any(|b| {
        b < 0x20 || b == 0x7f || b.is_ascii_whitespace() || matches!(b, b'/' | b'\'' | b'"')
    }) {
        return Err(format!("invalid domain {domain:?}"));
    }
    Ok(())
}

pub fn validate_name(name: &str) -> Result<(), String> {
    valid_name(name).then_some(()).ok_or_else(|| format!("invalid user/client name {name:?}"))
}

pub fn validate_endpoint_address(address: &str) -> Result<String, String> {
    let ip: Ipv4Addr =
        address.trim().parse().map_err(|_| format!("invalid IPv4 address {address:?}"))?;
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return Err(format!("invalid endpoint address {address}"));
    }
    Ok(ip.to_string())
}

pub fn validate_port(port: u16) -> Result<u16, String> {
    if port == 0 {
        return Err("port must be in 1..=65535".to_string());
    }
    Ok(port)
}

pub fn parse_groups(text: &str) -> Result<Groups, String> {
    let mut groups = Groups::new();
    let text = text.trim();
    if text.is_empty() {
        return Ok(groups);
    }
    for token in text.split(',') {
        let token = token.trim();
        let gid = match token {
            "cpu_access" => CPU_ACCESS_GID,
            "compute" => COMPUTE_GID,
            "import" => IMPORT_GID,
            other => {
                if other.is_empty()
                    || (other.len() > 1 && other.starts_with('0'))
                    || !other.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(format!("invalid group id {other:?}"));
                }
                other.parse::<u64>().map_err(|_| format!("invalid group id {other:?}"))?
            }
        };
        groups.insert(gid);
    }
    Ok(groups)
}

pub fn format_groups(groups: &Groups) -> String {
    groups.iter().map(|gid| gid.to_string()).collect::<Vec<_>>().join(",")
}

pub(crate) fn hex16(bytes: &[u8; 16]) -> String {
    hex_encode(bytes)
}

pub(crate) fn adm_mesh_dir(root: &Path) -> PathBuf {
    root_path(root, "/adm/mesh")
}

pub(crate) fn state_dir(root: &Path, domain: &str) -> PathBuf {
    adm_mesh_dir(root).join(domain)
}

pub(crate) fn state_path(root: &Path, domain: &str, name: &str) -> PathBuf {
    state_dir(root, domain).join(name)
}

pub(crate) fn peers_dir(root: &Path, domain: &str) -> PathBuf {
    state_path(root, domain, "peers")
}

pub(crate) fn clients_dir(root: &Path, domain: &str) -> PathBuf {
    state_path(root, domain, "clients")
}

pub(crate) fn peer_cred_path(root: &Path, domain: &str, node: &str) -> PathBuf {
    peers_dir(root, domain).join(format!("{node}.cred"))
}

pub(crate) fn client_meta_path(root: &Path, domain: &str, name: &str) -> PathBuf {
    clients_dir(root, domain).join(format!("{name}.invite"))
}

pub(crate) fn runtime_dom_dir(root: &Path, domain: &str) -> PathBuf {
    root_path(root, &format!("/n/dom/{domain}"))
}

pub(crate) fn login_keys_path(root: &Path) -> PathBuf {
    root_path(root, "/adm/mesh/login.keys")
}

pub fn publication_dir(domain: &str) -> String {
    format!("/n/dom/{domain}")
}

pub fn receipt_path(domain: &str) -> String {
    format!("/n/dom/{domain}/receipt")
}

pub(crate) fn active_path(root: &Path) -> PathBuf {
    adm_mesh_dir(root).join("active")
}

pub(crate) fn vault_path(root: &Path, user: &str) -> PathBuf {
    root_path(root, &format!("/usr/{user}/lib/mesh.vault"))
}

pub(crate) fn published_unix(path: &Path) -> Result<u64, String> {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

pub(crate) fn root_pin(
    domain: &str,
    issuer_id: [u8; 16],
    kid: u16,
    ca_pub: [u8; 32],
) -> Result<RootPin, String> {
    Ok(RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer_id).map_err(|_| "root issuer id must be nonzero")?,
            kid: KeyId::new(kid).map_err(|_| "root key id must be nonzero")?,
            ed25519_pub: ca_pub,
        },
    })
}

pub fn resolve_domain(root: &Path, requested: Option<&str>) -> Result<String, String> {
    if let Some(domain) = requested {
        validate_domain(domain)?;
        return Ok(domain.to_string());
    }
    if let Ok(text) = read_text(&active_path(root)) {
        let domain = text.trim();
        if !domain.is_empty()
            && validate_domain(domain).is_ok()
            && state_path(root, domain, "state").is_file()
        {
            return Ok(domain.to_string());
        }
    }
    let base = adm_mesh_dir(root);
    if let Ok(entries) = fs::read_dir(&base) {
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join("state").is_file() && validate_domain(&name).is_ok() {
                found.push(name);
            }
        }
        found.sort();
        if found.len() == 1 {
            return Ok(found.remove(0));
        }
        if found.len() > 1 && found.iter().any(|d| d == DEFAULT_DOMAIN) {
            return Ok(DEFAULT_DOMAIN.to_string());
        }
    }
    if state_path(root, DEFAULT_DOMAIN, "state").is_file() {
        return Ok(DEFAULT_DOMAIN.to_string());
    }
    Err("no mesh domain state; run `meshsetup create` or `meshsetup join` first".to_string())
}

pub(crate) fn write_active_domain(root: &Path, domain: &str) -> Result<(), String> {
    write_if_changed(&active_path(root), format!("{domain}\n").as_bytes(), PUBLIC_MODE).map(|_| ())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateMeta {
    pub kind: StateKind,
    pub domain: String,
    pub issuer_id: [u8; 16],
    pub kid: u16,
    pub epoch: u16,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub user: String,
    pub uid: u64,
    pub groups: Groups,
    pub first_node: Option<[u8; 16]>,
    pub first_vault: bool,
    pub server_node: [u8; 16],
}

impl StateMeta {
    pub fn render(&self) -> String {
        format!(
            "kind={}\ndomain={}\nissuer={}\nkid={}\nepoch={}\nendpoint={}\nport={}\nnic={}\nuser={}\nuid={}\ngroups={}\nfirst_node={}\nfirst_vault={}\nserver_node={}\n",
            self.kind.as_str(),
            self.domain,
            hex16(&self.issuer_id),
            self.kid,
            self.epoch,
            self.endpoint,
            self.port,
            self.nic.as_deref().unwrap_or(""),
            self.user,
            self.uid,
            format_groups(&self.groups),
            self.first_node.as_ref().map(hex16).unwrap_or_default(),
            u8::from(self.first_vault),
            hex16(&self.server_node),
        )
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut fields = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err("state: malformed line".to_string());
            };
            if fields.insert(key.to_string(), value.to_string()).is_some() {
                return Err(format!("state: duplicate field {key}"));
            }
        }
        if fields.contains_key("version") {
            return Err("state: legacy versioned state rejected; re-provision".to_string());
        }
        let get = |name: &str| -> Result<&str, String> {
            fields.get(name).map(String::as_str).ok_or_else(|| format!("state: missing {name}"))
        };
        let kind = StateKind::parse(get("kind")?)?;
        let domain = get("domain")?.to_string();
        validate_domain(&domain)?;
        let issuer_id = parse_hex16(get("issuer")?).map_err(|e| format!("state: issuer: {e}"))?;
        if issuer_id == [0u8; 16] {
            return Err("state: zero issuer id".to_string());
        }
        let kid = get("kid")?.parse::<u16>().map_err(|_| "state: bad kid".to_string())?;
        if kid == 0 {
            return Err("state: zero kid".to_string());
        }
        let epoch = get("epoch")?.parse::<u16>().map_err(|_| "state: bad epoch".to_string())?;
        if epoch == 0 {
            return Err("state: zero epoch".to_string());
        }
        let endpoint = validate_endpoint_address(get("endpoint")?)?;
        let port =
            validate_port(get("port")?.parse::<u16>().map_err(|_| "state: bad port".to_string())?)?;
        let nic_text = get("nic")?.trim();
        let nic = (!nic_text.is_empty()).then(|| nic_text.to_string());
        if let Some(name) = &nic
            && name.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20)
        {
            return Err("state: bad nic".to_string());
        }
        let user = get("user")?.to_string();
        validate_name(&user)?;
        let uid = get("uid")?.parse::<u64>().map_err(|_| "state: bad uid".to_string())?;
        Uid::new(uid).map_err(|_| "state: reserved uid".to_string())?;
        let groups = parse_groups(get("groups")?)?;
        let first_node_text = get("first_node")?.trim();
        let first_node = if first_node_text.is_empty() {
            None
        } else {
            let bytes =
                parse_hex16(first_node_text).map_err(|e| format!("state: first_node: {e}"))?;
            if bytes == [0u8; 16] {
                return Err("state: zero first_node".to_string());
            }
            Some(bytes)
        };
        let first_vault = match get("first_vault")? {
            "0" => false,
            "1" => true,
            _ => return Err("state: bad first_vault".to_string()),
        };
        let server_node =
            parse_hex16(get("server_node")?).map_err(|e| format!("state: server_node: {e}"))?;
        if server_node == [0u8; 16] {
            return Err("state: zero server_node".to_string());
        }
        let expected = [
            "kind",
            "domain",
            "issuer",
            "kid",
            "epoch",
            "endpoint",
            "port",
            "nic",
            "user",
            "uid",
            "groups",
            "first_node",
            "first_vault",
            "server_node",
        ];
        if let Some(unknown) = fields.keys().find(|k| !expected.contains(&k.as_str())) {
            return Err(format!("state: unknown field {unknown}"));
        }
        Ok(Self {
            kind,
            domain,
            issuer_id,
            kid,
            epoch,
            endpoint,
            port,
            nic,
            user,
            uid,
            groups,
            first_node,
            first_vault,
            server_node,
        })
    }
}

pub(crate) fn write_state_meta(root: &Path, meta: &StateMeta) -> Result<bool, String> {
    write_if_changed(
        &state_path(root, &meta.domain, "state"),
        meta.render().as_bytes(),
        PUBLIC_MODE,
    )
}

pub(crate) fn read_state_meta(root: &Path, domain: &str) -> Result<StateMeta, String> {
    validate_domain(domain)?;
    let path = state_path(root, domain, "state");
    let text = read_text(&path)?;
    let meta = StateMeta::parse(&text)?;
    if meta.domain != domain {
        return Err(format!("state: domain {} does not match directory {domain}", meta.domain));
    }
    Ok(meta)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientMeta {
    pub domain: String,
    pub client: String,
    pub user: String,
    pub uid: u64,
    pub groups: Groups,
    pub serial: u64,
    pub node: [u8; 16],
    pub cred: String,
}

impl ClientMeta {
    pub fn render(&self) -> String {
        format!(
            "domain={}\nclient={}\nuser={}\nuid={}\ngroups={}\nserial={}\nnode={}\ncred={}\n",
            self.domain,
            self.client,
            self.user,
            self.uid,
            format_groups(&self.groups),
            self.serial,
            hex16(&self.node),
            self.cred,
        )
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut fields = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err("invite metadata: malformed line".to_string());
            };
            if fields.insert(key.to_string(), value.to_string()).is_some() {
                return Err(format!("invite metadata: duplicate field {key}"));
            }
        }
        if fields.contains_key("version") {
            return Err("invite metadata: legacy versioned metadata rejected".to_string());
        }
        let expected =
            ["domain", "client", "user", "uid", "groups", "serial", "node", "cred"];
        if let Some(unknown) = fields.keys().find(|k| !expected.contains(&k.as_str())) {
            return Err(format!("invite metadata: unknown field {unknown}"));
        }
        let get = |name: &str| -> Result<&str, String> {
            fields
                .get(name)
                .map(String::as_str)
                .ok_or_else(|| format!("invite metadata: missing {name}"))
        };
        let domain = get("domain")?.to_string();
        validate_domain(&domain)?;
        let client = get("client")?.to_string();
        validate_name(&client)?;
        let user = get("user")?.to_string();
        validate_name(&user)?;
        let uid = get("uid")?.parse::<u64>().map_err(|_| "invite metadata: bad uid".to_string())?;
        Uid::new(uid).map_err(|_| "invite metadata: reserved uid".to_string())?;
        let groups = parse_groups(get("groups")?)?;
        let serial =
            get("serial")?.parse::<u64>().map_err(|_| "invite metadata: bad serial".to_string())?;
        Serial::new(serial).map_err(|_| "invite metadata: zero serial".to_string())?;
        let node = parse_hex16(get("node")?).map_err(|e| format!("invite metadata: node: {e}"))?;
        let cred = get("cred")?.to_string();
        if cred != format!("peers/{}.cred", hex16(&node)) {
            return Err("invite metadata: credential path does not match node".to_string());
        }
        Ok(Self { domain, client, user, uid, groups, serial, node, cred })
    }
}

/// A fully parsed, signature-verified domain state. Secrets are zeroized on drop.
pub struct LoadedState {
    pub meta: StateMeta,
    pub ca_pub: [u8; 32],
    pub ca_seed: Option<Zeroizing<[u8; 32]>>,
    pub psk: Zeroizing<[u8; 32]>,
    pub server_x25519: Zeroizing<[u8; 32]>,
    pub server_ed25519: Zeroizing<[u8; 32]>,
    pub server_pub: [u8; 32],
    pub server_cred: Vec<u8>,
    pub crl: Vec<u8>,
    pub crl_fields: CrlFields,
    crl_state: CrlState,
    pub users_body: Vec<u8>,
    pub users_sig: Vec<u8>,
    pub users_seq: u64,
    pub directory: Directory,
    pub peers: BTreeMap<String, Vec<u8>>,
    pub clients: Vec<ClientMeta>,
}

impl LoadedState {
    pub fn authority(&self) -> Result<&Zeroizing<[u8; 32]>, String> {
        self.ca_seed.as_ref().ok_or_else(|| "joined node has no local authority key".to_string())
    }

    pub fn root_pin(&self) -> Result<RootPin, String> {
        root_pin(&self.meta.domain, self.meta.issuer_id, self.meta.kid, self.ca_pub)
    }

    pub fn fresh_crl(&self, now_unix: u64) -> Result<crypto::identity::FreshCrl<'_>, String> {
        self.crl_state.fresh(now_unix).map_err(|e| format!("CRL freshness: {e:?}"))
    }

    pub fn verify_credential(
        &self,
        raw: &[u8],
        expected_pub: Option<&[u8; 32]>,
        now_unix: u64,
    ) -> Result<ParsedCredential, String> {
        self.verify_credential_info(raw, expected_pub, now_unix).map(|(parsed, _, _)| parsed)
    }

    pub fn verify_credential_info(
        &self,
        raw: &[u8],
        expected_pub: Option<&[u8; 32]>,
        now_unix: u64,
    ) -> Result<(ParsedCredential, Groups, crypto::identity::Principal), String> {
        let parsed =
            ParsedCredential::from_bytes(raw).map_err(|e| format!("credential: {e:?}"))?;
        let fresh = self.fresh_crl(now_unix)?;
        let pubkey = expected_pub.copied().unwrap_or(parsed.leaf().fields.static_x25519_pub);
        let verified = parsed
            .verify(&self.root_pin()?, &pubkey, fresh.fields().current_epoch, &fresh)
            .map_err(|e| format!("credential refused: {e:?}"))?;
        let groups = Groups::from_idset(verified.granted_groups().clone());
        let principal = verified.principal();
        Ok((parsed, groups, principal))
    }

    pub fn server_credential(&self) -> Result<ParsedCredential, String> {
        ParsedCredential::from_bytes(&self.server_cred)
            .map_err(|e| format!("server credential: {e:?}"))
    }

    pub fn peer_credential(&self, node: &[u8; 16]) -> Option<&Vec<u8>> {
        self.peers.get(&hex16(node))
    }

    pub fn node_digest_hex(&self) -> String {
        hex_encode(&crypto::mac::blake3_hash(&self.server_cred))
    }

    pub fn witness_public_hex(&self) -> String {
        hex_encode(&DalekEd25519.pubkey_from_seed(&self.server_ed25519))
    }

    pub fn epoch_floor(&self) -> u16 {
        self.crl_fields.current_epoch
    }
}

fn reject_zero32(value: &[u8; 32], what: &str) -> Result<(), String> {
    if value.iter().all(|&b| b == 0) {
        return Err(format!("{what}: zero key material"));
    }
    Ok(())
}

pub(crate) fn credential_node(raw: &[u8]) -> Result<[u8; 16], String> {
    let parsed = ParsedCredential::from_bytes(raw).map_err(|e| format!("credential: {e:?}"))?;
    let leaf = parsed.leaf();
    let node = leaf.fields.node_id().0;
    if leaf.fields.static_x25519_pub == [0u8; 32] {
        return Err("credential binds a zero static key".to_string());
    }
    Ok(node)
}

pub(crate) fn max_serial_in_peers(root: &Path, domain: &str) -> Result<u64, String> {
    let dir = peers_dir(root, domain);
    let mut max = 0u64;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".cred") {
                continue;
            }
            let raw = read_bytes(&entry.path())?;
            let parsed =
                ParsedCredential::from_bytes(&raw).map_err(|e| format!("{}: {e:?}", entry.path().display()))?;
            max = max.max(parsed.leaf().fields.reference.serial.get());
        }
    }
    Ok(max)
}

pub(crate) fn allocate_serial(root: &Path, domain: &str) -> Result<u64, String> {
    let max = max_serial_in_peers(root, domain)?;
    let next = max.checked_add(1).ok_or_else(|| "certificate serial space exhausted".to_string())?;
    Serial::new(next).map(|serial| serial.get()).map_err(|_| "certificate serial space exhausted".to_string())
}

pub(crate) fn write_peer_credential(root: &Path, domain: &str, raw: &[u8]) -> Result<PathBuf, String> {
    let node = credential_node(raw)?;
    let dir = peers_dir(root, domain);
    crate::fsutil::ensure_dir(&dir, crate::fsutil::SECRET_DIR_MODE)?;
    let node_hex = hex16(&node);
    let path = peer_cred_path(root, domain, &node_hex);
    if path.exists() {
        if read_bytes(&path)? != raw {
            return Err(format!("{}: existing credential differs", path.display()));
        }
        let _ = write_if_changed(&path, raw, PUBLIC_MODE)?;
        return Ok(path);
    }
    write_atomic(&path, raw, PUBLIC_MODE)?;
    Ok(path)
}

pub(crate) fn load_state(root: &Path, domain: &str) -> Result<LoadedState, String> {
    let meta = read_state_meta(root, domain)?;
    let dir = state_dir(root, domain);
    let ca_pub = {
        let parsed =
            parse_hex32(&read_text(&dir.join("ca.pub"))?).map_err(|e| format!("ca.pub: {e}"))?;
        reject_zero32(&parsed, "ca.pub")?;
        parsed
    };
    let ca_key_path = dir.join("ca.key");
    let ca_seed = match meta.kind {
        StateKind::Authority => {
            let seed = read_hex32(&ca_key_path)?;
            reject_zero32(&seed, "ca.key")?;
            let derived = DalekEd25519.pubkey_from_seed(&seed);
            if derived != ca_pub {
                return Err("ca.key does not match ca.pub".to_string());
            }
            Some(seed)
        }
        StateKind::Joined => {
            if ca_key_path.exists() {
                return Err("joined node must not retain a local ca.key".to_string());
            }
            None
        }
    };
    let psk = read_hex32(&dir.join("dom.psk"))?;
    reject_zero32(&psk, "dom.psk")?;
    let server_x25519 = read_hex32(&dir.join("server.x25519"))?;
    reject_zero32(&server_x25519, "server.x25519")?;
    let server_ed25519 = read_hex32(&dir.join("server.ed25519"))?;
    reject_zero32(&server_ed25519, "server.ed25519")?;
    let server_pub = X25519.pubkey_from_secret(&server_x25519);
    let server_node = node_id_from_pubkey(&server_pub);
    if server_node != meta.server_node {
        return Err("server.x25519 does not match state server_node".to_string());
    }
    let pin = root_pin(domain, meta.issuer_id, meta.kid, ca_pub)?;
    let server_cred_path = peers_dir(root, domain).join(format!("{}.cred", hex16(&server_node)));
    let server_cred = read_bytes(&server_cred_path)?;
    let server_parsed = ParsedCredential::from_bytes(&server_cred)
        .map_err(|e| format!("server credential: {e:?}"))?;
    let server_leaf = server_parsed.leaf();
    if server_leaf.fields.subject != Subject::Node
        || server_leaf.fields.node_id().0 != server_node
        || server_leaf.fields.static_x25519_pub != server_pub
    {
        return Err("server credential does not bind server identity".to_string());
    }
    if server_leaf.fields.beacon_signing_pub() != Some(&DalekEd25519.pubkey_from_seed(&server_ed25519)) {
        return Err("server credential beacon key does not match server.ed25519".to_string());
    }

    let crl_path = dir.join("revoked.roar");
    let crl = read_bytes(&crl_path)?;
    let published = published_unix(&crl_path)?;
    let verified_crl = VerifiedCrl::verify(&crl, &pin, published)
        .map_err(|e| format!("CRL verification failed: {e:?}"))?;
    let crl_fields = verified_crl.fields();
    if crl_fields.current_epoch == 0 {
        return Err("CRL publishes no epoch".to_string());
    }
    let crl_state = CrlState::restore(verified_crl);

    let users_body = read_bytes(&dir.join("users"))?;
    let users_sig = read_bytes(&dir.join("users.sig"))?;
    let verified = VerifiedDirectory::verify(&users_sig, &users_body, &pin, 0)
        .map_err(|e| format!("signed users directory: {e:?}"))?;
    let users_seq = verified.sequence();
    let directory = Directory::parse(
        std::str::from_utf8(&users_body).map_err(|_| "users: not UTF-8".to_string())?,
    )?;

    let mut peers = BTreeMap::new();
    let peers_path = peers_dir(root, domain);
    if let Ok(entries) = fs::read_dir(&peers_path) {
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".cert") {
                return Err(format!(
                    "{}: legacy peer certificate rejected; re-provision",
                    entry.path().display()
                ));
            }
            if name.ends_with(".cred") {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let node_text = name.trim_end_matches(".cred");
            let node = parse_hex16(node_text)
                .map_err(|_| format!("{}: bad peer node id", peers_path.join(&name).display()))?;
            let raw = read_bytes(&peers_path.join(&name))?;
            let parsed = ParsedCredential::from_bytes(&raw)
                .map_err(|e| format!("{}: {e:?}", peers_path.join(&name).display()))?;
            if parsed.leaf().fields.node_id().0 != node {
                return Err(format!(
                    "{}: node id does not match credential",
                    peers_path.join(&name).display()
                ));
            }
            peers.insert(node_text.to_string(), raw);
        }
    }
    if !peers.contains_key(&hex16(&server_node)) {
        return Err("server credential is missing from peers".to_string());
    }

    let mut clients = Vec::new();
    let clients_path = clients_dir(root, domain);
    if let Ok(entries) = fs::read_dir(&clients_path) {
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".invite") {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let stem = name.trim_end_matches(".invite");
            let path = clients_path.join(&name);
            let meta = ClientMeta::parse(&read_text(&path)?)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if meta.client != stem {
                return Err(format!("{}: client name does not match filename", path.display()));
            }
            if meta.domain != domain {
                return Err(format!("{}: invite metadata names another domain", path.display()));
            }
            if !peers.contains_key(&hex16(&meta.node)) {
                return Err(format!("{}: referenced peer credential is missing", path.display()));
            }
            clients.push(meta);
        }
    }

    Ok(LoadedState {
        meta,
        ca_pub,
        ca_seed,
        psk,
        server_x25519,
        server_ed25519,
        server_pub,
        server_cred,
        crl,
        crl_fields,
        crl_state,
        users_body,
        users_sig,
        users_seq,
        directory,
        peers,
        clients,
    })
}

/// Parse a 64-hex public key argument or file.
pub fn read_public_key(arg: &str) -> Result<[u8; 32], String> {
    let text = match fs::read_to_string(arg) {
        Ok(text) => text,
        Err(_) => arg.to_string(),
    };
    parse_hex32(&text)
}
