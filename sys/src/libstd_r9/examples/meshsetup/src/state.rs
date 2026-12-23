//! Persistent `/adm/mesh/<domain>/` layout, metadata, and validation helpers.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MeshCert, SignedCrlHeader,
};
use crypto::crl::decode_crl;
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use crypto::userdir::{UserDirectory, verify_signed};
use zeroize::Zeroizing;

use crate::fsutil::{
    PUBLIC_MODE, hex_encode, parse_hex16, parse_hex32, read_bytes, read_hex32, read_text,
    root_path, write_if_changed,
};

pub const DEFAULT_DOMAIN: &str = "glenda.r9";
pub const DEFAULT_USER: &str = "glenda";
pub const DEFAULT_UID: u32 = 1000;
pub const DEFAULT_PORT: u16 = 17010;
pub const DEFAULT_KID: u16 = 1;
pub const DEFAULT_EPOCH: u16 = 1;

pub const CPU_ACCESS_BIT: u8 = 0;
pub const COMPUTE_BIT: u8 = 1;
pub const CPU_ACCESS_GROUP: u64 = 1 << CPU_ACCESS_BIT;
pub const COMPUTE_GROUP: u64 = 1 << COMPUTE_BIT;
/// Both the legacy `cpu_access` bit and the Nix `compute` bit.
pub const DEFAULT_USER_GROUPS: u64 = CPU_ACCESS_GROUP | COMPUTE_GROUP;
pub const GROUP_LABELS: [(u8, &str); 2] =
    [(CPU_ACCESS_BIT, "cpu_access"), (COMPUTE_BIT, "compute")];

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
    crypto::userdir::valid_name(name)
        .then_some(())
        .ok_or_else(|| format!("invalid user/client name {name:?}"))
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

pub fn parse_groups(text: &str) -> Result<u64, String> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| "not a group mask".to_string()),
        None => text.parse().map_err(|_| "not a group mask".to_string()),
    }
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

pub(crate) fn peer_cert_path(root: &Path, domain: &str, node: &str) -> PathBuf {
    peers_dir(root, domain).join(format!("{node}.cert"))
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

pub(crate) fn active_path(root: &Path) -> PathBuf {
    adm_mesh_dir(root).join("active")
}

pub(crate) fn vault_path(root: &Path, user: &str) -> PathBuf {
    root_path(root, &format!("/usr/{user}/lib/mesh.vault"))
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
    pub kid: u16,
    pub epoch: u16,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub user: String,
    pub uid: u32,
    pub groups: u64,
    pub first_node: Option<[u8; 16]>,
    pub first_vault: bool,
    pub server_node: [u8; 16],
}

impl StateMeta {
    pub fn render(&self) -> String {
        format!(
            "version=1\nkind={}\ndomain={}\nkid={}\nepoch={}\nendpoint={}\nport={}\nnic={}\nuser={}\nuid={}\ngroups=0x{:016x}\nfirst_node={}\nfirst_vault={}\nserver_node={}\n",
            self.kind.as_str(),
            self.domain,
            self.kid,
            self.epoch,
            self.endpoint,
            self.port,
            self.nic.as_deref().unwrap_or(""),
            self.user,
            self.uid,
            self.groups,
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
        let get = |name: &str| -> Result<&str, String> {
            fields.get(name).map(String::as_str).ok_or_else(|| format!("state: missing {name}"))
        };
        if get("version")? != "1" {
            return Err("state: unsupported version".to_string());
        }
        let kind = StateKind::parse(get("kind")?)?;
        let domain = get("domain")?.to_string();
        validate_domain(&domain)?;
        let kid = get("kid")?.parse::<u16>().map_err(|_| "state: bad kid".to_string())?;
        let epoch = get("epoch")?.parse::<u16>().map_err(|_| "state: bad epoch".to_string())?;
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
        let uid = get("uid")?.parse::<u32>().map_err(|_| "state: bad uid".to_string())?;
        if uid == 0 || uid == u32::MAX {
            return Err("state: reserved uid".to_string());
        }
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
            "version",
            "kind",
            "domain",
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
    pub uid: u32,
    pub groups: u64,
    pub serial: u32,
    pub node: [u8; 16],
    pub cert: String,
}

impl ClientMeta {
    pub fn render(&self) -> String {
        format!(
            "version=1\ndomain={}\nclient={}\nuser={}\nuid={}\ngroups=0x{:016x}\nserial={}\nnode={}\ncert={}\n",
            self.domain,
            self.client,
            self.user,
            self.uid,
            self.groups,
            self.serial,
            hex16(&self.node),
            self.cert,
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
        let expected =
            ["version", "domain", "client", "user", "uid", "groups", "serial", "node", "cert"];
        if let Some(unknown) = fields.keys().find(|k| !expected.contains(&k.as_str())) {
            return Err(format!("invite metadata: unknown field {unknown}"));
        }
        let get = |name: &str| -> Result<&str, String> {
            fields
                .get(name)
                .map(String::as_str)
                .ok_or_else(|| format!("invite metadata: missing {name}"))
        };
        if get("version")? != "1" {
            return Err("invite metadata: unsupported version".to_string());
        }
        let domain = get("domain")?.to_string();
        validate_domain(&domain)?;
        let client = get("client")?.to_string();
        validate_name(&client)?;
        let user = get("user")?.to_string();
        validate_name(&user)?;
        let uid = get("uid")?.parse::<u32>().map_err(|_| "invite metadata: bad uid".to_string())?;
        if uid == 0 || uid == u32::MAX {
            return Err("invite metadata: reserved uid".to_string());
        }
        let groups = parse_groups(get("groups")?)?;
        let serial =
            get("serial")?.parse::<u32>().map_err(|_| "invite metadata: bad serial".to_string())?;
        if serial == 0 {
            return Err("invite metadata: zero serial".to_string());
        }
        let node = parse_hex16(get("node")?).map_err(|e| format!("invite metadata: node: {e}"))?;
        let cert = get("cert")?.to_string();
        if cert != format!("peers/{}.cert", hex16(&node)) {
            return Err("invite metadata: cert path does not match node".to_string());
        }
        Ok(Self { domain, client, user, uid, groups, serial, node, cert })
    }
}

/// A fully parsed, signature-verified domain state. Secrets are zeroized on drop.
pub(crate) struct LoadedState {
    pub meta: StateMeta,
    pub ca_pub: [u8; 32],
    pub ca_seed: Option<Zeroizing<[u8; 32]>>,
    pub psk: Zeroizing<[u8; 32]>,
    pub server_x25519: Zeroizing<[u8; 32]>,
    pub server_ed25519: Zeroizing<[u8; 32]>,
    pub server_pub: [u8; 32],
    pub server_cert: MeshCert,
    pub crl: Vec<u8>,
    pub crl_header: SignedCrlHeader,
    pub users_body: Vec<u8>,
    pub users_sig: Vec<u8>,
    pub users_seq: u64,
    pub directory: UserDirectory,
    pub peers: BTreeMap<String, (Vec<u8>, MeshCert)>,
    pub clients: Vec<ClientMeta>,
}

impl LoadedState {
    pub fn authority(&self) -> Result<&Zeroizing<[u8; 32]>, String> {
        self.ca_seed.as_ref().ok_or_else(|| "joined node has no local authority key".to_string())
    }

    pub fn authority_dir(&self) -> InlineAuthorityDir {
        InlineAuthorityDir {
            root_kid: self.meta.kid,
            root_ed25519_pub: self.ca_pub,
            delegated: None,
        }
    }

    pub fn crl_checker(&self) -> Result<crypto::cert::RoaringCrl, String> {
        let (crl, _) = decode_crl(
            &self.crl,
            &self.meta.domain,
            &self.authority_dir(),
            self.crl_header.current_epoch(),
            0,
        )
        .map_err(|e| format!("CRL verification failed: {e:?}"))?;
        Ok(crl)
    }

    pub fn peer(&self, node: &[u8; 16]) -> Option<&(Vec<u8>, MeshCert)> {
        self.peers.get(&hex16(node))
    }
}

fn reject_zero32(value: &[u8; 32], what: &str) -> Result<(), String> {
    if value.iter().all(|&b| b == 0) {
        return Err(format!("{what}: zero key material"));
    }
    Ok(())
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
    let server_cert_raw = read_bytes(&peer_cert_path(root, domain, &hex16(&meta.server_node)))?;
    let server_cert = domctl::decode_cert_file(&server_cert_raw)
        .map_err(|e| format!("server certificate: {e}"))?;

    let crl = read_bytes(&dir.join("revoked.roar"))?;
    let authority =
        InlineAuthorityDir { root_kid: meta.kid, root_ed25519_pub: ca_pub, delegated: None };
    let (_crl_checker, crl_header) = decode_crl(&crl, domain, &authority, 0, 0)
        .map_err(|e| format!("CRL verification failed: {e:?}"))?;
    if crl_header.current_epoch() == 0 {
        return Err("CRL publishes no epoch".to_string());
    }
    let users_body = read_bytes(&dir.join("users"))?;
    let users_sig = read_bytes(&dir.join("users.sig"))?;
    let verified = verify_signed(&DalekEd25519, &users_sig, &users_body, domain, 0, |kid| {
        (kid == meta.kid).then_some(ca_pub)
    })
    .map_err(|e| format!("signed users directory: {e}"))?;
    let users_seq = verified.seq;
    let directory = verified.directory;

    let mut peers = BTreeMap::new();
    let peers_path = peers_dir(root, domain);
    if let Ok(entries) = fs::read_dir(&peers_path) {
        let mut names = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".cert") {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let node_text = name.trim_end_matches(".cert");
            let node = parse_hex16(node_text)
                .map_err(|_| format!("{}: bad peer node id", peers_path.join(&name).display()))?;
            let raw = read_bytes(&peers_path.join(&name))?;
            if raw.len() != crypto::cert::MESH_CERT_LEN {
                return Err(format!(
                    "{}: wrong certificate length",
                    peers_path.join(&name).display()
                ));
            }
            let cert = MeshCert::from_bytes(&raw)
                .map_err(|e| format!("{}: {e:?}", peers_path.join(&name).display()))?;
            if cert.node_id != node {
                return Err(format!(
                    "{}: node id does not match certificate",
                    peers_path.join(&name).display()
                ));
            }
            peers.insert(node_text.to_string(), (raw, cert));
        }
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
                return Err(format!("{}: referenced peer certificate is missing", path.display()));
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
        server_cert,
        crl,
        crl_header,
        users_body,
        users_sig,
        users_seq,
        directory,
        peers,
        clients,
    })
}

/// Validate that a peer certificate binds the expected key, role, CA, CRL and epoch.
pub(crate) fn verify_peer_cert(
    cert: &MeshCert,
    expected_pub: Option<&[u8; 32]>,
    required_flags: u8,
    state: &LoadedState,
    crl: &crypto::cert::RoaringCrl,
) -> Result<(), String> {
    if cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Err("certificate asserts AUTHORITY".to_string());
    }
    let authority = state.authority_dir();
    cert.verify_chain(
        &DalekEd25519,
        crl,
        &authority,
        &crypto::cert::hash_auth_domain(&state.meta.domain),
        required_flags,
        state.crl_header.current_epoch(),
        expected_pub,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

/// Parse a 64-hex public key argument or file.
pub fn read_public_key(arg: &str) -> Result<[u8; 32], String> {
    let text = match fs::read_to_string(arg) {
        Ok(text) => text,
        Err(_) => arg.to_string(),
    };
    parse_hex32(&text)
}
