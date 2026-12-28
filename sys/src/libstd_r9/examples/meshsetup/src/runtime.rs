//! Runtime projection, activation, verification, and show reports.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use crypto::identity::{Domain, ParsedCredential, Principal, Subject, Uid};
use crypto::key::{DalekEd25519, Ed25519Signer};
use zeroize::Zeroizing;

use crate::cpusrv::{CpusrvControl, CpusrvOutcome, CpusrvSpec, RexecSpec, ensure_cpusrv};
use crate::fsutil::{
    Ctl, PUBLIC_DIR_MODE, PUBLIC_MODE, SECRET_DIR_MODE, SECRET_MODE, ensure_dir, file_mode,
    hex_encode, write_if_changed,
};
use crate::state::{
    CPU_ACCESS_GID, Groups, LoadedState, StateKind, client_meta_path, clients_dir, format_groups,
    login_keys_path, peer_cred_path, peers_dir, resolve_domain, runtime_dom_dir, state_dir,
    state_path, vault_path, write_active_domain,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectionReport {
    pub domain: String,
    pub written: usize,
    pub unchanged: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CtlProjectionReport {
    pub domain: String,
    pub written: usize,
    pub kept: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivateReport {
    pub domain: String,
    pub kind: StateKind,
    pub projection: ProjectionReport,
    pub ctl: CtlProjectionReport,
    pub cpusrv: Option<CpusrvOutcome>,
}

impl ActivateReport {
    pub fn render(&self) -> String {
        let cpusrv = match self.cpusrv {
            Some(CpusrvOutcome::AlreadyReady) => "already-ready",
            Some(CpusrvOutcome::Started) => "started",
            None => "unchanged",
        };
        format!(
            "domain={} kind={} files-written={} files-unchanged={} ctl-written={} ctl-kept={} cpusrv={}",
            self.domain,
            self.kind.as_str(),
            self.projection.written,
            self.projection.unchanged,
            self.ctl.written,
            self.ctl.kept,
            cpusrv
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShowReport {
    pub domain: String,
    pub kind: StateKind,
    pub endpoint: String,
    pub port: u16,
    pub nic: Option<String>,
    pub server_node: String,
    pub server_public_key: String,
    pub ca_public_key: String,
    pub first_user: String,
    pub first_uid: u64,
    pub first_groups: Groups,
    pub clients: Vec<String>,
}

impl ShowReport {
    pub fn render(&self) -> String {
        let next_step = match self.kind {
            StateKind::Authority => {
                "run `r9term-desktop enroll --name <name>` on the client, then `meshsetup invite --show-qr` on the Pi"
            }
            StateKind::Joined => {
                "this node joined an existing domain; enroll clients on the domain authority"
            }
        };
        format!(
            "domain={}\nkind={}\nendpoint={}\nport={}\nnic={}\nserver-node={}\nserver-public-key={}\nca-public-key={}\nfirst-user={} uid={} groups={}\nclients={}\nnext-step={}\n",
            self.domain,
            self.kind.as_str(),
            self.endpoint,
            self.port,
            self.nic.as_deref().unwrap_or("-"),
            self.server_node,
            self.server_public_key,
            self.ca_public_key,
            self.first_user,
            self.first_uid,
            format_groups(&self.first_groups),
            if self.clients.is_empty() { "-".to_string() } else { self.clients.join(",") },
            next_step,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyReport {
    pub domain: String,
    pub kind: String,
    pub endpoint: String,
    pub port: u16,
    pub server_node: String,
    pub server_public_key: String,
    pub ca_public_key: String,
    pub users_seq: u64,
    pub crl_seq: u64,
    pub crl_epoch: u16,
    pub client_names: Vec<String>,
    pub facts: Vec<String>,
    pub failures: Vec<String>,
    pub cpusrv_ready: bool,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "domain={}\nkind={}\nendpoint={}\nport={}\nserver-node={}\nserver-public-key={}\nca-public-key={}\nusers-seq={}\ncrl-seq={} crl-epoch={}\nclients={}\ncpusrv={}\nchecks={} failures={}\n",
            self.domain,
            self.kind,
            self.endpoint,
            self.port,
            self.server_node,
            self.server_public_key,
            self.ca_public_key,
            self.users_seq,
            self.crl_seq,
            self.crl_epoch,
            if self.client_names.is_empty() {
                "-".to_string()
            } else {
                self.client_names.join(",")
            },
            if self.cpusrv_ready { "ready" } else { "not-ready" },
            self.facts.len(),
            self.failures.len(),
        );
        for failure in &self.failures {
            out.push_str("FAIL ");
            out.push_str(failure);
            out.push('\n');
        }
        out
    }
}

pub(crate) fn expected_login_keys(state: &LoadedState) -> String {
    let dom = &state.meta.domain;
    format!(
        "# Public mesh login keys for domain {dom} (generated by meshsetup).\n\
         key proto=mesh_ca dom={dom} kid={} epoch={} pub={} issuer={}\n\
         key proto=mesh_users dom={dom} path=/n/dom/{dom}/users\n\
         key proto=mesh_crl dom={dom} path=/n/dom/{dom}/revoked.roar\n",
        state.meta.kid,
        state.meta.epoch,
        hex_encode(&state.ca_pub),
        hex_encode(&state.meta.issuer_id)
    )
}

fn put_file(
    path: &Path,
    bytes: &[u8],
    written: &mut usize,
    unchanged: &mut usize,
) -> Result<(), String> {
    if write_if_changed(path, bytes, PUBLIC_MODE)? {
        *written += 1;
    } else {
        *unchanged += 1;
    }
    Ok(())
}

fn project_runtime_with_state(
    root: &Path,
    state: &LoadedState,
    written: &mut usize,
    unchanged: &mut usize,
) -> Result<(), String> {
    let domain = &state.meta.domain;
    let dom_dir = runtime_dom_dir(root, domain);
    ensure_dir(&dom_dir, PUBLIC_DIR_MODE)?;
    let rt_peers = dom_dir.join("peers");
    ensure_dir(&rt_peers, PUBLIC_DIR_MODE)?;
    put_file(&dom_dir.join("revoked.roar"), &state.crl, written, unchanged)?;
    put_file(&dom_dir.join("current.crl"), &state.crl, written, unchanged)?;
    put_file(&dom_dir.join("users"), &state.users_body, written, unchanged)?;
    put_file(&dom_dir.join("users.sig"), &state.users_sig, written, unchanged)?;
    put_file(&dom_dir.join("node.cred"), &state.server_cred, written, unchanged)?;
    for (node, raw) in &state.peers {
        put_file(&rt_peers.join(format!("{node}.cred")), raw, written, unchanged)?;
    }
    if let Ok(entries) = fs::read_dir(&rt_peers) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stale = name.strip_suffix(".cred").is_some_and(|node| !state.peers.contains_key(node))
                || name.ends_with(".cert");
            if stale {
                let _ = fs::remove_file(entry.path());
                *written += 1;
            }
        }
    }
    let keys = expected_login_keys(state);
    put_file(&login_keys_path(root), keys.as_bytes(), written, unchanged)?;
    Ok(())
}

pub(crate) fn project_runtime_files(root: &Path, domain: &str) -> Result<ProjectionReport, String> {
    let state = crate::state::load_state(root, domain)?;
    let failures = validate_loaded_state(root, &state);
    if !failures.is_empty() {
        return Err(format!("persisted state validation failed: {}", failures.join("; ")));
    }
    let mut written = 0;
    let mut unchanged = 0;
    project_runtime_with_state(root, &state, &mut written, &mut unchanged)?;
    Ok(ProjectionReport { domain: domain.to_string(), written, unchanged })
}

/// Recreate the public runtime namespace projection (`/n/dom/<dom>`,
/// `/adm/mesh/login.keys`) from persisted state without generating anything.
pub fn project_runtime(root: &Path, domain: Option<&str>) -> Result<ProjectionReport, String> {
    let domain = resolve_domain(root, domain)?;
    project_runtime_files(root, &domain)
}

struct CtlDesired {
    ca: String,
    id: Zeroizing<String>,
    psk: Zeroizing<String>,
    peer: Zeroizing<String>,
    crl: String,
    users: String,
}

fn desired_ctl_lines(state: &LoadedState) -> Result<CtlDesired, String> {
    let dom = &state.meta.domain;
    let issuer = hex_encode(&state.meta.issuer_id);
    let ca = format!(
        "key proto=mesh_ca dom={dom} kid={} epoch={} pub={} issuer={issuer}",
        state.meta.kid,
        state.meta.epoch,
        hex_encode(&state.ca_pub)
    );
    let server = state.server_credential()?;
    let leaf = server.leaf();
    let serial = leaf.fields.reference.serial;
    let issuer_kid = leaf.fields.issuer_kid.get();
    let priv_hex = Zeroizing::new(hex_encode(&state.server_x25519[..]));
    let sign_hex = Zeroizing::new(hex_encode(&state.server_ed25519[..]));
    let cred_hex = Zeroizing::new(hex_encode(&state.server_cred));
    let id = Zeroizing::new(format!(
        "key proto=mesh_id role=server dom={dom} issuer={issuer} kid={issuer_kid} serial={serial} cred={} !priv={} !sign={}",
        cred_hex.as_str(),
        priv_hex.as_str(),
        sign_hex.as_str()
    ));
    let psk_hex = Zeroizing::new(hex_encode(&state.psk[..]));
    let psk = Zeroizing::new(format!("key proto=mesh_peer dom={dom} !psk={}", psk_hex.as_str()));
    let node = hex_encode(&state.meta.server_node);
    let server_pub = hex_encode(&state.server_pub);
    let peer = Zeroizing::new(format!(
        "key proto=mesh_peer dom={dom} node={node} rs={server_pub} !psk={}",
        psk_hex.as_str()
    ));
    let crl = format!("key proto=mesh_crl dom={dom} path=/n/dom/{dom}/revoked.roar");
    let users = format!("key proto=mesh_users dom={dom} path=/n/dom/{dom}/users");
    Ok(CtlDesired { ca, id, psk, peer, crl, users })
}

#[derive(Clone, Debug)]
struct CtlLine {
    attrs: Vec<(String, String)>,
    private: Vec<String>,
}

fn unquote_attr(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        raw[1..raw.len() - 1].replace("''", "'")
    } else {
        raw.to_string()
    }
}

fn parse_ctl_line(line: &str) -> Option<CtlLine> {
    let rest = line.strip_prefix("key ")?;
    let mut attrs = Vec::new();
    let mut private = Vec::new();
    for token in rest.split_whitespace() {
        if let Some(name) = token.strip_suffix('?') {
            private.push(name.to_string());
        } else if let Some((name, value)) = token.split_once('=') {
            attrs.push((name.to_string(), unquote_attr(value)));
        } else {
            attrs.push((token.to_string(), String::new()));
        }
    }
    Some(CtlLine { attrs, private })
}

impl CtlLine {
    fn get(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    fn has_private(&self, name: &str) -> bool {
        self.private.iter().any(|n| n == name)
    }
}

fn ctl_lines(listing: &str) -> Vec<CtlLine> {
    listing.lines().filter_map(parse_ctl_line).collect()
}

fn matching<'a>(lines: &'a [CtlLine], proto: &str, dom: &str) -> Vec<&'a CtlLine> {
    lines
        .iter()
        .filter(|line| line.get("proto") == Some(proto) && line.get("dom") == Some(dom))
        .collect()
}

fn project_factotum_state(
    state: &LoadedState,
    ctl: &mut dyn Ctl,
) -> Result<CtlProjectionReport, String> {
    let dom = state.meta.domain.as_str();
    let desired = desired_ctl_lines(state)?;
    let listing = ctl.listing()?;
    let lines = ctl_lines(&listing);
    let mut written = 0usize;
    let mut kept = 0usize;

    let ca_pub = hex_encode(&state.ca_pub);
    let issuer = hex_encode(&state.meta.issuer_id);
    let kid = state.meta.kid.to_string();
    let epoch = state.meta.epoch.to_string();
    let cas = matching(&lines, "mesh_ca", dom);
    if cas.is_empty() {
        ctl.write_line(&desired.ca)?;
        written += 1;
    } else if cas.len() > 1 {
        return Err(format!("factotum has duplicate mesh_ca keys for dom {dom}"));
    } else {
        let line = cas[0];
        if line.get("pub") != Some(ca_pub.as_str())
            || line.get("kid") != Some(kid.as_str())
            || line.get("epoch") != Some(epoch.as_str())
            || line.get("issuer") != Some(issuer.as_str())
        {
            return Err(format!("factotum already trusts another mesh_ca for dom {dom}"));
        }
        kept += 1;
    }

    let crl_path = format!("/n/dom/{dom}/revoked.roar");
    let crls = matching(&lines, "mesh_crl", dom);
    let crl_ok = crls.len() == 1 && crls[0].get("path") == Some(crl_path.as_str());
    if !crl_ok {
        if !crls.is_empty() {
            ctl.write_line(&format!("delkey proto=mesh_crl dom={dom}"))?;
            written += 1;
        }
        ctl.write_line(&desired.crl)?;
        written += 1;
    } else {
        kept += 1;
    }

    let users_path = format!("/n/dom/{dom}/users");
    let users = matching(&lines, "mesh_users", dom);
    let users_ok = users.len() == 1 && users[0].get("path") == Some(users_path.as_str());
    if !users_ok {
        if !users.is_empty() {
            ctl.write_line(&format!("delkey proto=mesh_users dom={dom}"))?;
            written += 1;
        }
        ctl.write_line(&desired.users)?;
        written += 1;
    } else {
        kept += 1;
    }

    let server = state.server_credential()?;
    let reference = server.leaf().fields.reference;
    let serial = reference.serial.to_string();
    let cred_hex = hex_encode(&state.server_cred);
    let ids: Vec<&CtlLine> = matching(&lines, "mesh_id", dom)
        .into_iter()
        .filter(|line| line.get("role") == Some("server"))
        .collect();
    if ids.is_empty() {
        ctl.write_line(desired.id.as_str())?;
        written += 1;
    } else if ids.len() > 1 {
        return Err(format!("factotum has duplicate server mesh_id keys for dom {dom}"));
    } else {
        let line = ids[0];
        if line.get("cred") != Some(cred_hex.as_str())
            || line.get("serial") != Some(serial.as_str())
            || line.get("issuer") != Some(issuer.as_str())
            || !line.has_private("!priv")
            || !line.has_private("!sign")
        {
            return Err(format!("factotum has a different server mesh_id for dom {dom}"));
        }
        kept += 1;
    }

    let domain_psk: Vec<&CtlLine> = matching(&lines, "mesh_peer", dom)
        .into_iter()
        .filter(|line| line.get("node").is_none())
        .collect();
    if domain_psk.is_empty() {
        ctl.write_line(desired.psk.as_str())?;
        written += 1;
    } else if domain_psk.len() > 1 {
        return Err(format!("factotum has duplicate domain PSK keys for dom {dom}"));
    } else {
        if !domain_psk[0].has_private("!psk") {
            return Err(format!("factotum domain PSK key for dom {dom} has no private value"));
        }
        kept += 1;
    }

    let node_hex = hex_encode(&state.meta.server_node);
    let server_pub = hex_encode(&state.server_pub);
    let server_peer: Vec<&CtlLine> = matching(&lines, "mesh_peer", dom)
        .into_iter()
        .filter(|line| line.get("node") == Some(node_hex.as_str()))
        .collect();
    if server_peer.is_empty() {
        ctl.write_line(desired.peer.as_str())?;
        written += 1;
    } else if server_peer.len() > 1 {
        return Err(format!("factotum has duplicate server peer keys for dom {dom}"));
    } else {
        let line = server_peer[0];
        if line.get("rs") != Some(server_pub.as_str()) || !line.has_private("!psk") {
            return Err(format!("factotum server peer for dom {dom} does not match"));
        }
        kept += 1;
    }

    Ok(CtlProjectionReport { domain: dom.to_string(), written, kept })
}

/// Project keys into `/mnt/factotum/ctl` without duplicating or overwriting
/// a different authority/server identity.
pub fn project_factotum(
    root: &Path,
    domain: Option<&str>,
    ctl: &mut dyn Ctl,
) -> Result<CtlProjectionReport, String> {
    let domain = resolve_domain(root, domain)?;
    let state = crate::state::load_state(root, &domain)?;
    project_factotum_state(&state, ctl)
}

/// Restore persisted state into the runtime namespace, factotum ctl, and
/// cpusrv after reboot without generating or rotating any key material.
pub fn activate(
    root: &Path,
    domain: Option<&str>,
    ctl: &mut dyn Ctl,
    cpusrv: &mut dyn CpusrvControl,
    start_cpusrv: bool,
) -> Result<ActivateReport, String> {
    let domain = resolve_domain(root, domain)?;
    let state = crate::state::load_state(root, &domain)?;
    let failures = validate_loaded_state(root, &state);
    if !failures.is_empty() {
        return Err(format!("persisted state validation failed: {}", failures.join("; ")));
    }
    let mut written = 0;
    let mut unchanged = 0;
    project_runtime_with_state(root, &state, &mut written, &mut unchanged)?;
    let projection = ProjectionReport { domain: domain.clone(), written, unchanged };
    let ctl_report = project_factotum_state(&state, ctl)?;
    let spec = CpusrvSpec::for_loaded_state(&state, "/bin/cpusrv")?;
    let outcome = if start_cpusrv { Some(ensure_cpusrv(&spec, cpusrv)?) } else { None };
    write_active_domain(root, &domain)?;
    Ok(ActivateReport {
        domain,
        kind: state.meta.kind,
        projection,
        ctl: ctl_report,
        cpusrv: outcome,
    })
}

pub fn cpusrv_spec(root: &Path, requested_domain: Option<&str>) -> Result<CpusrvSpec, String> {
    let domain = resolve_domain(root, requested_domain)?;
    let state = crate::state::load_state(root, &domain)?;
    CpusrvSpec::for_loaded_state(&state, "/bin/cpusrv")
}

/// Disabled-by-default per-call `rexec` provisioning spec. Enabling requires
/// an explicit caller decision; normal activation never starts rexec.
pub fn rexec_spec(root: &Path, requested_domain: Option<&str>) -> Result<RexecSpec, String> {
    let domain = resolve_domain(root, requested_domain)?;
    let state = crate::state::load_state(root, &domain)?;
    RexecSpec::for_loaded_state(&state, "/bin/rexexec")
}

fn check_mode(path: &Path, expected: u32, failures: &mut Vec<String>) {
    match file_mode(path) {
        Some(mode) if mode == expected => {}
        Some(mode) => failures.push(format!(
            "{}: mode {:03o}, expected {:03o}",
            path.display(),
            mode,
            expected
        )),
        None => failures.push(format!("{}: missing", path.display())),
    }
}

fn check_loaded_crypto(
    root: &Path,
    state: &LoadedState,
    now: u64,
) -> Vec<String> {
    let mut failures = Vec::new();
    match state.fresh_crl(now) {
        Ok(_) => {}
        Err(error) => failures.push(error),
    }
    let domain = Domain::from_name(&state.meta.domain);

    if let Some(node) = state.meta.first_node {
        match state.peer_credential(&node) {
            None => failures.push("first-user credential is missing from peers".to_string()),
            Some(raw) => match state.verify_credential_info(raw, None, now) {
                Err(e) => failures.push(format!("first-user credential refused: {e}")),
                Ok((parsed, groups, principal)) => {
                    let leaf = parsed.leaf();
                    match Uid::new(state.meta.uid) {
                        Err(_) => failures.push("first-user uid is reserved".to_string()),
                        Ok(uid) => {
                            if leaf.fields.subject != Subject::User(uid) {
                                failures.push("first-user credential must carry NAMED USER".to_string());
                            }
                            if principal != Principal::User(domain, uid) {
                                failures.push("first-user credential principal mismatch".to_string());
                            }
                            if state.directory.user_name(uid) != Some(state.meta.user.as_str()) {
                                failures.push("first user is missing from the signed users directory".to_string());
                            }
                        }
                    }
                    if groups != state.meta.groups {
                        failures.push("first-user credential groups do not match state".to_string());
                    }
                    if !groups.contains(CPU_ACCESS_GID) {
                        failures.push("first user lacks the cpu_access group".to_string());
                    }
                }
            },
        }
    }
    if state.meta.first_vault {
        let Some(node) = state.meta.first_node else {
            failures.push("first_vault set without a first-user node".to_string());
            return failures;
        };
        if state.peer_credential(&node).is_none() {
            failures.push("first_vault set without a first-user credential".to_string());
        }
        let path = vault_path(root, &state.meta.user);
        match fs::read(&path) {
            Ok(raw) => {
                if !raw.starts_with(factotum::vault::MAGIC)
                    || factotum::vault::vault_params(&raw).is_err()
                {
                    failures.push(format!("{}: legacy or invalid vault", path.display()));
                }
            }
            Err(e) => failures.push(format!("{}: missing first-user vault ({e})", path.display())),
        }
        if let Some(raw) = state.peer_credential(&node) {
            let digest = factotum::vault::identity::companion_basename(raw);
            if let Some(parent) = path.parent() {
                let companion = parent.join(&digest);
                match fs::read(&companion) {
                    Ok(bytes) if bytes == *raw => {}
                    Ok(_) => failures.push(format!(
                        "{}: companion credential differs from state",
                        companion.display()
                    )),
                    Err(e) => failures.push(format!(
                        "{}: missing companion credential ({e})",
                        companion.display()
                    )),
                }
            }
        }
    }

    let server_cred = state.server_credential();
    match server_cred {
        Err(e) => failures.push(e),
        Ok(server) => {
            let leaf = server.leaf();
            if leaf.fields.subject != Subject::Node {
                failures.push("server credential must be NODE-only".to_string());
            }
            if leaf.fields.static_x25519_pub != state.server_pub
                || leaf.fields.node_id().0 != state.meta.server_node
            {
                failures.push("server credential does not bind server.x25519".to_string());
            }
            if leaf.fields.beacon_signing_pub()
                != Some(&DalekEd25519.pubkey_from_seed(&state.server_ed25519))
            {
                failures.push("server credential beacon key does not match server.ed25519".to_string());
            }
            if let Err(e) =
                state.verify_credential_info(&state.server_cred, Some(&state.server_pub), now)
            {
                failures.push(format!("server credential refused: {e}"));
            }
        }
    }

    for (node, raw) in &state.peers {
        match state.verify_credential_info(raw, None, now) {
            Err(e) => failures.push(format!("peer {node}: credential refused: {e}")),
            Ok((parsed, groups, principal)) => {
                let leaf = parsed.leaf();
                if hex_encode(&leaf.fields.node_id().0) != *node {
                    failures.push(format!("peer {node}: node id does not match credential"));
                }
                match principal {
                    Principal::User(_, uid) => {
                        if leaf.fields.subject != Subject::User(uid) {
                            failures.push(format!("peer {node}: user credential subject mismatch"));
                        }
                        if state.directory.user_name(uid).is_none() {
                            failures.push(format!("peer {node}: uid {uid} has no directory entry"));
                        }
                        if groups.is_empty() {
                            // user credentials may legitimately carry an empty set only via explicit policy
                        }
                    }
                    Principal::Node(..) => {
                        if leaf.fields.subject != Subject::Node {
                            failures.push(format!("peer {node}: node credential subject mismatch"));
                        }
                    }
                    Principal::Anonymous => {
                        failures.push(format!("peer {node}: anonymous credential rejected"));
                    }
                }
            }
        }
    }

    for client in &state.clients {
        let node_hex = hex_encode(&client.node);
        match state.peer_credential(&client.node) {
            None => failures.push(format!("client {}: peer credential missing", client.client)),
            Some(raw) => match ParsedCredential::from_bytes(raw) {
                Err(e) => failures.push(format!("client {}: credential: {e:?}", client.client)),
                Ok(cred) => {
                    let leaf = cred.leaf();
                    if leaf.fields.reference.serial.get() != client.serial {
                        failures.push(format!("client {}: serial mismatch", client.client));
                    }
                    match Uid::new(client.uid) {
                        Err(_) => failures.push(format!("client {}: reserved uid", client.client)),
                        Ok(uid) => {
                            if leaf.fields.subject != Subject::User(uid) {
                                failures.push(format!("client {}: subject mismatch", client.client));
                            }
                            if state.directory.user_name(uid) != Some(client.user.as_str()) {
                                failures.push(format!(
                                    "client {}: user not in signed directory",
                                    client.client
                                ));
                            }
                        }
                    }
                    if state.verify_credential_info(raw, None, now).is_ok_and(|(_, groups, _)| {
                        groups != client.groups
                    }) {
                        failures.push(format!("client {}: groups mismatch", client.client));
                    }
                }
            },
        }
        if !state.peers.contains_key(&node_hex) {
            failures.push(format!("client {}: node {node_hex} has no peer credential", client.client));
        }
    }
    failures
}

pub(crate) fn validate_loaded_state(root: &Path, state: &LoadedState) -> Vec<String> {
    let mut failures = Vec::new();
    let domain = &state.meta.domain;
    let dir = state_dir(root, domain);
    check_mode(&dir, SECRET_DIR_MODE, &mut failures);
    check_mode(&peers_dir(root, domain), SECRET_DIR_MODE, &mut failures);
    check_mode(&clients_dir(root, domain), SECRET_DIR_MODE, &mut failures);
    check_mode(&dir.join("state"), PUBLIC_MODE, &mut failures);
    check_mode(&dir.join("ca.pub"), PUBLIC_MODE, &mut failures);
    match state.meta.kind {
        StateKind::Authority => {
            check_mode(&dir.join("ca.key"), SECRET_MODE, &mut failures);
        }
        StateKind::Joined => {
            if dir.join("ca.key").exists() {
                failures.push("joined node retains a local ca.key".to_string());
            }
        }
    }
    check_mode(&dir.join("dom.psk"), SECRET_MODE, &mut failures);
    check_mode(&dir.join("server.x25519"), SECRET_MODE, &mut failures);
    check_mode(&dir.join("server.ed25519"), SECRET_MODE, &mut failures);
    check_mode(&dir.join("users"), PUBLIC_MODE, &mut failures);
    check_mode(&dir.join("users.sig"), PUBLIC_MODE, &mut failures);
    check_mode(&dir.join("revoked.roar"), PUBLIC_MODE, &mut failures);
    for node in state.peers.keys() {
        check_mode(&peer_cred_path(root, domain, node), PUBLIC_MODE, &mut failures);
    }
    for client in &state.clients {
        let path = client_meta_path(root, domain, &client.client);
        check_mode(&path, PUBLIC_MODE, &mut failures);
        if !state.peers.contains_key(&hex_encode(&client.node)) {
            failures.push(format!("client {}: referenced peer credential missing", client.client));
        }
    }
    if state.meta.first_vault {
        let path = vault_path(root, &state.meta.user);
        check_mode(&path, SECRET_MODE, &mut failures);
        if let Some(node) = state.meta.first_node
            && let Some(raw) = state.peer_credential(&node)
            && let Some(parent) = path.parent()
        {
            let digest = factotum::vault::identity::companion_basename(raw);
            check_mode(&parent.join(&digest), 0o400, &mut failures);
        }
    }
    failures.extend(check_loaded_crypto(root, state, crate::now_unix()));
    failures
}

fn check_runtime_files(root: &Path, state: &LoadedState) -> Vec<String> {
    let mut failures = Vec::new();
    let domain = &state.meta.domain;
    let dom_dir = runtime_dom_dir(root, domain);
    let checks: [(&str, &[u8]); 5] = [
        ("revoked.roar", &state.crl),
        ("current.crl", &state.crl),
        ("users", &state.users_body),
        ("users.sig", &state.users_sig),
        ("node.cred", &state.server_cred),
    ];
    for (name, expected) in checks {
        let path = dom_dir.join(name);
        match fs::read(&path) {
            Ok(bytes) if bytes == expected => {}
            Ok(_) => {
                failures.push(format!("runtime {} differs from persisted state", path.display()))
            }
            Err(e) => failures.push(format!("runtime {}: {e}", path.display())),
        }
        check_mode(&path, PUBLIC_MODE, &mut failures);
    }
    let rt_peers = dom_dir.join("peers");
    for (node, raw) in &state.peers {
        let path = rt_peers.join(format!("{node}.cred"));
        match fs::read(&path) {
            Ok(bytes) if bytes == *raw => {}
            Ok(_) => {
                failures.push(format!("runtime {} differs from persisted peer", path.display()))
            }
            Err(e) => failures.push(format!("runtime {}: {e}", path.display())),
        }
        check_mode(&path, PUBLIC_MODE, &mut failures);
    }
    if let Ok(entries) = fs::read_dir(&rt_peers) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if (name.strip_suffix(".cred").is_some_and(|node| !state.peers.contains_key(node)))
                || name.ends_with(".cert")
            {
                failures.push(format!(
                    "runtime peer {} is not in persisted state",
                    entry.path().display()
                ));
            }
        }
    } else {
        failures.push(format!("runtime {}: missing", rt_peers.display()));
    }
    let keys_path = login_keys_path(root);
    let expected = expected_login_keys(state);
    match fs::read(&keys_path) {
        Ok(bytes) if bytes == expected.as_bytes() => {}
        Ok(_) => {
            failures.push(format!("{}: does not match public login keys", keys_path.display()))
        }
        Err(e) => failures.push(format!("{}: {e}", keys_path.display())),
    }
    if let Ok(text) = fs::read_to_string(&keys_path)
        && text.lines().any(|line| line.starts_with("key ") && line.contains('!'))
    {
        failures.push(format!("{}: contains private key material", keys_path.display()));
    }
    check_mode(&keys_path, PUBLIC_MODE, &mut failures);
    let secrets = [
        hex_encode(&state.psk[..]),
        hex_encode(&state.server_x25519[..]),
        hex_encode(&state.server_ed25519[..]),
    ];
    let mut public_files = vec![dir_file(root, domain, "state"), keys_path, dom_dir.join("users")];
    for client in &state.clients {
        public_files.push(client_meta_path(root, domain, &client.client));
    }
    for path in public_files {
        if let Ok(text) = fs::read_to_string(&path)
            && secrets.iter().any(|secret| text.contains(secret))
        {
            failures.push(format!("{}: exposes secret material", path.display()));
        }
    }
    failures
}

fn dir_file(root: &Path, domain: &str, name: &str) -> PathBuf {
    state_path(root, domain, name)
}

fn check_ctl_listing(state: &LoadedState, listing: &str) -> Vec<String> {
    let mut failures = Vec::new();
    let dom = state.meta.domain.as_str();
    let lines = ctl_lines(listing);
    let ca_pub = hex_encode(&state.ca_pub);
    let issuer = hex_encode(&state.meta.issuer_id);
    let kid = state.meta.kid.to_string();
    let epoch = state.meta.epoch.to_string();
    let cred_hex = hex_encode(&state.server_cred);
    let node_hex = hex_encode(&state.meta.server_node);
    let server_pub = hex_encode(&state.server_pub);
    let serial = state
        .server_credential()
        .map(|s| s.leaf().fields.reference.serial.to_string())
        .unwrap_or_default();

    let secrets = [
        ("domain PSK", hex_encode(&state.psk[..])),
        ("server X25519 key", hex_encode(&state.server_x25519[..])),
        ("server Ed25519 key", hex_encode(&state.server_ed25519[..])),
    ];
    for (what, secret) in &secrets {
        if listing.contains(secret) {
            failures.push(format!("factotum ctl listing exposes the {what}"));
        }
    }
    if let Some(seed) = &state.ca_seed
        && listing.contains(&hex_encode(&seed[..]))
    {
        failures.push("factotum ctl listing exposes the CA seed".to_string());
    }

    let cas = matching(&lines, "mesh_ca", dom);
    if cas.len() != 1 {
        failures
            .push(format!("factotum ctl: expected 1 mesh_ca key for {dom}, found {}", cas.len()));
    } else if cas[0].get("pub") != Some(ca_pub.as_str())
        || cas[0].get("kid") != Some(kid.as_str())
        || cas[0].get("epoch") != Some(epoch.as_str())
        || cas[0].get("issuer") != Some(issuer.as_str())
    {
        failures.push(format!("factotum ctl: mesh_ca for {dom} does not match state"));
    }

    let ids: Vec<&CtlLine> = matching(&lines, "mesh_id", dom)
        .into_iter()
        .filter(|line| line.get("role") == Some("server"))
        .collect();
    if ids.len() != 1 {
        failures.push(format!(
            "factotum ctl: expected 1 server mesh_id for {dom}, found {}",
            ids.len()
        ));
    } else if ids[0].get("cred") != Some(cred_hex.as_str())
        || ids[0].get("serial") != Some(serial.as_str())
        || ids[0].get("issuer") != Some(issuer.as_str())
        || !ids[0].has_private("!priv")
        || !ids[0].has_private("!sign")
    {
        failures.push(format!("factotum ctl: server mesh_id for {dom} does not match state"));
    }

    let domain_psk: Vec<&CtlLine> = matching(&lines, "mesh_peer", dom)
        .into_iter()
        .filter(|line| line.get("node").is_none())
        .collect();
    if domain_psk.len() != 1 {
        failures.push(format!(
            "factotum ctl: expected 1 domain PSK peer for {dom}, found {}",
            domain_psk.len()
        ));
    } else if !domain_psk[0].has_private("!psk") {
        failures.push(format!("factotum ctl: domain PSK peer for {dom} has no private value"));
    }

    let server_peer: Vec<&CtlLine> = matching(&lines, "mesh_peer", dom)
        .into_iter()
        .filter(|line| line.get("node") == Some(node_hex.as_str()))
        .collect();
    if server_peer.len() != 1 {
        failures.push(format!(
            "factotum ctl: expected 1 server peer for {dom}, found {}",
            server_peer.len()
        ));
    } else if server_peer[0].get("rs") != Some(server_pub.as_str())
        || !server_peer[0].has_private("!psk")
    {
        failures.push(format!("factotum ctl: server peer for {dom} does not match state"));
    }

    let crl_path = format!("/n/dom/{dom}/revoked.roar");
    let crls = matching(&lines, "mesh_crl", dom);
    if crls.len() != 1 || crls[0].get("path") != Some(crl_path.as_str()) {
        failures.push(format!("factotum ctl: mesh_crl for {dom} is missing or stale"));
    }
    let users_path = format!("/n/dom/{dom}/users");
    let users = matching(&lines, "mesh_users", dom);
    if users.len() != 1 || users[0].get("path") != Some(users_path.as_str()) {
        failures.push(format!("factotum ctl: mesh_users for {dom} is missing or stale"));
    }
    failures
}

/// Validate persisted state, runtime projection, factotum ctl, and the
/// cpusrv listener; collects every failure explicitly.
pub fn verify(
    root: &Path,
    requested_domain: Option<&str>,
    ctl: &mut dyn Ctl,
    cpusrv: &mut dyn CpusrvControl,
) -> Result<VerifyReport, String> {
    let domain = resolve_domain(root, requested_domain)?;
    let state = crate::state::load_state(root, &domain).map_err(|e| format!("verify: {e}"))?;
    let mut facts = Vec::new();
    let mut failures = validate_loaded_state(root, &state);
    if failures.is_empty() {
        facts.push("persisted state and credentials valid".to_string());
    }
    let runtime_failures = check_runtime_files(root, &state);
    if runtime_failures.is_empty() {
        facts.push("runtime namespace projection valid".to_string());
    }
    failures.extend(runtime_failures);

    match ctl.listing() {
        Ok(listing) => {
            let ctl_failures = check_ctl_listing(&state, &listing);
            if ctl_failures.is_empty() {
                facts.push("factotum ctl projection valid".to_string());
            }
            failures.extend(ctl_failures);
        }
        Err(e) => failures.push(format!("factotum ctl unavailable: {e}")),
    }

    let spec = CpusrvSpec::for_loaded_state(&state, "/bin/cpusrv")?;
    let mut cpusrv_ready = false;
    match cpusrv.ready(&spec) {
        Ok(true) => {
            cpusrv_ready = true;
            facts.push("cpusrv listener ready".to_string());
        }
        Ok(false) => failures.push(format!(
            "cpusrv listener not ready on {}:{} for dom {domain}",
            state.meta.endpoint, state.meta.port
        )),
        Err(e) => failures.push(format!("cpusrv readiness probe failed: {e}")),
    }

    Ok(VerifyReport {
        domain,
        kind: state.meta.kind.as_str().to_string(),
        endpoint: state.meta.endpoint.clone(),
        port: state.meta.port,
        server_node: hex_encode(&state.meta.server_node),
        server_public_key: hex_encode(&state.server_pub),
        ca_public_key: hex_encode(&state.ca_pub),
        users_seq: state.users_seq,
        crl_seq: state.crl_fields.seq,
        crl_epoch: state.crl_fields.current_epoch,
        client_names: state.clients.iter().map(|c| c.client.clone()).collect(),
        facts,
        failures,
        cpusrv_ready,
    })
}

/// Refresh runtime checks in a fresh process after reboot.
pub fn verify_runtime_after_activate(
    root: &Path,
    domain: &str,
    ctl: &mut dyn Ctl,
    cpusrv: &mut dyn CpusrvControl,
) -> Result<VerifyReport, String> {
    verify(root, Some(domain), ctl, cpusrv)
}

/// Non-secret summary for `meshsetup show`.
pub fn show(root: &Path, requested_domain: Option<&str>) -> Result<ShowReport, String> {
    let domain = resolve_domain(root, requested_domain)?;
    let state = crate::state::load_state(root, &domain)?;
    Ok(ShowReport {
        domain,
        kind: state.meta.kind,
        endpoint: state.meta.endpoint.clone(),
        port: state.meta.port,
        nic: state.meta.nic.clone(),
        server_node: hex_encode(&state.meta.server_node),
        server_public_key: hex_encode(&state.server_pub),
        ca_public_key: hex_encode(&state.ca_pub),
        first_user: state.meta.user.clone(),
        first_uid: state.meta.uid,
        first_groups: state.meta.groups.clone(),
        clients: state.clients.iter().map(|c| c.client.clone()).collect(),
    })
}
