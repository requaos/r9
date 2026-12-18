//! `auth/enroll`: give this machine or person a domain identity (login
//! step 6, `LOGIN-MESH-DESIGN.md` §5c and §11).
//!
//! 1. factotum makes the X25519 key itself (ctl `key proto=mesh_id dom=<d>
//!    !priv?`); this program only ever reads its `pub=`.
//! 2. The claim, `ticket_id || pub || Keyed_BLAKE3(token, pub)`, goes to the
//!    domain's enrollment service (`/mnt/enroll/claim`, or `tcp!h!p` over 9P),
//!    which answers an `R9EB1` bundle: the new `MeshCert`, the entry
//!    gateway's certificate and the domain PSK wrapped under the token.
//! 3. The bundle is verified against the invite's trust anchor (`mesh_ca`),
//!    the CRL when one is given, the requested role and the pending key.
//! 4. factotum installs the trust anchor, the PSK, the gateway peer and the
//!    certificate (completing the pending key; it re-verifies).
//! 5. Proof of possession: the first `noise_ik` handshake with the gateway,
//!    whose [`pop::serve`] reports it to enrollsrv's `pop` before answering.
//! 6. factotum seals the identity, the trust anchor and the PSK into the
//!    `R9VAULT` vault (ctl `seal`) that `factotum -v` and login unlock.
//!
//! An offline (`R9QR1` kind 2) invite carries a certificate the authority
//! signed for a key `auth/enroll -k` made earlier; it is installed and
//! sealed the same way, with no claim and no proof (the authority saw the key).

#![forbid(unsafe_code)]

pub mod pop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod provision_v2;
pub use r9_enroll_v2 as v2;

use std::io::{Read, Write};

use crypto::cert::{
    CertFlags, DalekEd25519, InlineAuthorityDir, MeshCert, NoRevocations, RoaringCrl, RoaringSet,
    SignedCrlHeader, hash_auth_domain,
};
use factotum::attr::AttrList;
use factotum::login::FactotumIo;
use meshsession::{Framing, Params, RpcLine};
use r9_9p::client::Client;
use r9term_proto::qr_enroll::{
    EnrollBundle, QrEnrollmentInvite, build_claim_request, parse_qr_uri, verify_enroll_bundle_as,
    verify_offline_invite, wrap_psk,
};

/// The mesh service name a gateway's proof-of-possession responder answers.
pub const POP_SERVICE: &str = "enroll/pop";

/// What the certificate makes its holder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    /// A machine: `NODE` alone, its vault unlocked unattended at boot.
    Node,
    /// A person: `NODE | USER`, a directory entry names them at login.
    User,
}

impl Role {
    /// `node` or `user`.
    pub fn parse(s: &str) -> Result<Role, String> {
        match s {
            "node" => Ok(Role::Node),
            "user" => Ok(Role::User),
            _ => Err(format!("role must be node or user, not {s}")),
        }
    }

    fn leaf_roles(self) -> u8 {
        match self {
            Role::Node => CertFlags::NODE,
            Role::User => CertFlags::NODE | CertFlags::USER,
        }
    }

    fn check(self, cert: &MeshCert) -> Result<(), String> {
        if cert.cert_flags & CertFlags::AUTHORITY != 0 {
            return Err("the authority issued an AUTHORITY certificate".into());
        }
        let user = cert.cert_flags & CertFlags::USER != 0;
        match (self, user) {
            (Role::Node, true) => Err("a node enrollment got a user certificate".into()),
            (Role::User, false) => Err("a user enrollment got a node certificate".into()),
            _ => Ok(()),
        }
    }
}

/// The one claim exchange: 80 bytes in, the bundle out.
pub trait Claim {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String>;
}

impl<T: Claim + ?Sized> Claim for Box<T> {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        (**self).claim(request)
    }
}

/// The claim over 9P on a stream (`tcp!host!port`), hung up after the one
/// exchange.
pub struct NinepClaim<S: Read + Write>(pub Option<S>);

impl<S: Read + Write> Claim for NinepClaim<S> {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        let stream = self.0.take().ok_or("the claim connection is spent")?;
        ninep_exchange(stream, "claim", request, true)
    }
}

/// The claim through a mounted enrollment service (`/mnt/enroll`).
pub struct FileClaim(pub String);

impl Claim for FileClaim {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        let path = format!("{}/claim", self.0);
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{path}: {e}"))?;
        f.write_all(request).map_err(|e| format!("{path}: {e}"))?;
        let mut out = vec![0u8; 1024];
        let n = f.read(&mut out).map_err(|e| format!("{path}: {e}"))?;
        out.truncate(n);
        Ok(out)
    }
}

/// Walk to `name`, write `data`, and read the answer when `answer` is set.
pub fn ninep_exchange<S: Read + Write>(
    stream: S,
    name: &str,
    data: &[u8],
    answer: bool,
) -> Result<Vec<u8>, String> {
    let mut c = Client::new(stream);
    let e = |e: r9_9p::client::Error| format!("enroll service: {e}");
    c.version(8192 + 24, "9P2000").map_err(e)?;
    c.attach(0, "none", "").map_err(e)?;
    if c.walk(0, 1, &[name]).map_err(e)?.len() != 1 {
        return Err(format!("enroll service: no {name}"));
    }
    c.open(1, if answer { r9_9p::ORDWR } else { r9_9p::OWRITE }).map_err(e)?;
    c.write(1, 0, data).map_err(e)?;
    let out = if answer { c.read(1, 0, 4096).map_err(e)? } else { Vec::new() };
    let _ = c.clunk(1);
    let _ = c.clunk(0);
    Ok(out)
}

/// `tcp!host!port` as `host:port`; `None` for anything else.
pub fn tcp_addr(dial: &str) -> Option<String> {
    let mut parts = dial.split('!');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("tcp"), Some(host), Some(port), None) => Some(format!("{host}:{port}")),
        _ => None,
    }
}

/// Where the sealed identity goes and the passphrase that seals it.
pub struct VaultTarget {
    pub path: String,
    pub passphrase: String,
}

impl Drop for VaultTarget {
    fn drop(&mut self) {
        wipe_string(&mut self.passphrase);
    }
}

/// One enrollment's settings.
pub struct Options {
    pub role: Role,
    /// The login name a user enrollment asks the directory for.
    pub name: Option<String>,
    /// Re-enroll a domain that already has a certified key.
    pub force: bool,
    /// The domain's signed `revoked.roar`, and the path factotum reads it at.
    pub crl: Option<(Vec<u8>, Option<String>)>,
    /// The current epoch, when the caller knows better than the bundle.
    pub epoch: Option<u16>,
    /// `None` keeps the identity in factotum's memory only.
    pub vault: Option<VaultTarget>,
}

/// What an enrollment did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub dom: String,
    pub role: Role,
    pub principal_uid: u32,
    pub serial: u32,
    pub public: [u8; 32],
    /// The gateway confirmed the first handshake to enrollsrv.
    pub proved: bool,
    pub vault: Option<String>,
    /// What the domain authority must run so a user can log in (owner Q1).
    pub directory_request: Option<String>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

fn wipe_string(s: &mut String) {
    let zeros = "\0".repeat(s.len());
    s.replace_range(.., &zeros);
    std::hint::black_box(s.as_bytes());
    s.clear();
}

/// The keys of `proto` in `dom` that a ctl read lists.
fn listed<F: FactotumIo>(io: &mut F, proto: &str, dom: &str) -> Result<Vec<AttrList>, String> {
    let text = io.ctl_read()?;
    Ok(text
        .lines()
        .filter_map(|l| l.strip_prefix("key "))
        .map(AttrList::parse)
        .filter(|a| a.find_val("proto") == Some(proto) && a.find_val("dom") == Some(dom))
        .collect())
}

/// Ask factotum for a fresh pending key in `dom` and answer its public half.
pub fn keygen<F: FactotumIo>(io: &mut F, dom: &str, force: bool) -> Result<[u8; 32], String> {
    let force = if force { " force" } else { "" };
    io.ctl_write(&format!("key proto=mesh_id dom={dom} !priv?{force}"))
        .map_err(|e| format!("factotum: {e}"))?;
    pending_pub(io, dom)?.ok_or_else(|| "factotum listed no pending key".to_string())
}

/// The public half of `dom`'s pending key, if there is one.
pub fn pending_pub<F: FactotumIo>(io: &mut F, dom: &str) -> Result<Option<[u8; 32]>, String> {
    Ok(listed(io, "mesh_id", dom)?
        .iter()
        .find(|a| a.find_val("role") == Some(factotum::meshkey::PENDING_ROLE))
        .and_then(|a| a.find_val("pub").and_then(unhex32)))
}

fn check_dom(dom: &str) -> Result<(), String> {
    if dom.is_empty() || dom.bytes().any(|b| b <= b' ' || b == b'\'' || b == 0x7f) {
        return Err(format!("bad domain name {dom:?}"));
    }
    Ok(())
}

/// Verify a signed CRL against the root and the bundle's delegated issuer.
pub fn verified_crl(
    raw: &[u8],
    dom: &str,
    dir: &InlineAuthorityDir,
    epoch: u16,
) -> Result<RoaringCrl, String> {
    let (header, serials, uids) = SignedCrlHeader::decode_and_verify_chained(
        &DalekEd25519,
        &NoRevocations,
        dir,
        raw,
        &hash_auth_domain(dom),
        epoch,
        0,
    )
    .map_err(|e| format!("CRL refused: {e:?}"))?;
    Ok(RoaringCrl {
        serials: RoaringSet::from_bytes(serials).map_err(|e| format!("CRL serials: {e:?}"))?,
        uids: RoaringSet::from_bytes(uids).map_err(|e| format!("CRL uids: {e:?}"))?,
        min_valid_epoch: header.min_valid_epoch(),
    })
}

struct RpcConv<'a, F: FactotumIo> {
    io: &'a mut F,
    conv: usize,
}

impl<F: FactotumIo> RpcLine for RpcConv<'_, F> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        self.io.rpc(self.conv, line)
    }
}

struct Anchor {
    dom: String,
    kid: u16,
    ca_pub: [u8; 32],
}

/// Refuse a factotum that trusts another authority for `dom`, and say
/// whether it needs the invite's anchor.
fn anchor_needed<F: FactotumIo>(io: &mut F, a: &Anchor) -> Result<bool, String> {
    let cas = listed(io, "mesh_ca", &a.dom)?;
    if cas.is_empty() {
        return Ok(true);
    }
    if cas.iter().any(|k| k.find_val("pub").and_then(unhex32) != Some(a.ca_pub)) {
        return Err(format!("factotum trusts another authority for dom {}", a.dom));
    }
    Ok(false)
}

/// Install the trust anchor, CRL, PSK, gateway peer and certificate.
#[allow(clippy::too_many_arguments)]
fn install<F: FactotumIo>(
    io: &mut F,
    a: &Anchor,
    epoch: u16,
    crl_path: Option<&str>,
    psk: &[u8; 32],
    edge: Option<&MeshCert>,
    cert: &MeshCert,
    subca: Option<(&MeshCert, &[u8; 32])>,
) -> Result<(), String> {
    let dom = &a.dom;
    let ctl = |io: &mut F, line: &str| io.ctl_write(line).map_err(|e| format!("factotum: {e}"));
    if anchor_needed(io, a)? {
        ctl(
            io,
            &format!(
                "key proto=mesh_ca dom={dom} kid={} epoch={epoch} pub={}",
                a.kid,
                hex(&a.ca_pub)
            ),
        )?;
    }
    if let Some(path) = crl_path
        && listed(io, "mesh_crl", dom)?.is_empty()
    {
        ctl(io, &format!("key proto=mesh_crl dom={dom} path={path}"))?;
    }
    let mut psk_hex = hex(psk);
    let mut lines = vec![format!("key proto=mesh_peer dom={dom} !psk={psk_hex}")];
    if let Some(edge) = edge {
        lines.push(format!(
            "key proto=mesh_peer dom={dom} node={} rs={} !psk={psk_hex}",
            hex(&edge.node_id),
            hex(&edge.static_x25519_pub)
        ));
    }
    wipe_string(&mut psk_hex);
    let mut result = Ok(());
    for line in &mut lines {
        if result.is_ok() {
            result = ctl(io, line);
        }
        wipe_string(line);
    }
    result?;
    let mut line = format!("key proto=mesh_id dom={dom} cert={}", hex(&cert.to_bytes()));
    if let Some((sub, sub_pub)) = subca {
        line.push_str(&format!(" subca={} subca_pub={}", hex(&sub.to_bytes()), hex(sub_pub)));
    }
    ctl(io, &line)
}

fn seal<F: FactotumIo>(io: &mut F, dom: &str, vault: &VaultTarget) -> Result<(), String> {
    let pass = factotum::attr::AttrList(vec![factotum::attr::Attr {
        kind: factotum::attr::AttrKind::Nameval,
        name: "!passphrase".into(),
        val: vault.passphrase.clone(),
    }]);
    let mut line = format!("seal dom={dom} vault={} {}", vault.path, pass.fmt_attrs());
    let r = io.ctl_write(&line).map_err(|e| format!("factotum: {e}"));
    wipe_string(&mut line);
    let mut pass = pass;
    for a in pass.0.iter_mut() {
        wipe_string(&mut a.val);
    }
    r
}

fn directory_request(role: Role, dom: &str, name: Option<&str>, uid: u32) -> Option<String> {
    (role == Role::User).then(|| {
        format!(
            "domctl users add dom={dom} name={} uid={uid}\ndomctl users sign dom={dom} ca_key=<authority key>",
            name.unwrap_or("<login name>")
        )
    })
}

/// Enroll from a scanned invite.  `claim` reaches the enrollment service and
/// `dial` the invite's gateway; both are only used for an online ticket.
pub fn enroll<F, C, D, S>(
    io: &mut F,
    uri: &str,
    opts: &Options,
    claim: &mut C,
    dial: D,
) -> Result<Report, String>
where
    F: FactotumIo,
    C: Claim,
    D: FnOnce(&str) -> Result<S, String>,
    S: Read + Write,
{
    let invite = parse_qr_uri(uri).map_err(|e| format!("invite refused: {e:?}"))?;
    check_dom(invite.domain())?;
    let anchor = Anchor {
        dom: invite.domain().to_string(),
        kid: invite.ca_kid(),
        ca_pub: *invite.ca_ed25519_pub(),
    };
    anchor_needed(io, &anchor)?;
    match &invite {
        QrEnrollmentInvite::OnlineTicket { .. } => online(io, &invite, &anchor, opts, claim, dial),
        QrEnrollmentInvite::OfflineBundle { .. } => offline(io, &invite, &anchor, opts),
    }
}

fn online<F, C, D, S>(
    io: &mut F,
    invite: &QrEnrollmentInvite,
    a: &Anchor,
    opts: &Options,
    claim: &mut C,
    dial: D,
) -> Result<Report, String>
where
    F: FactotumIo,
    C: Claim,
    D: FnOnce(&str) -> Result<S, String>,
    S: Read + Write,
{
    let QrEnrollmentInvite::OnlineTicket {
        one_time_token,
        edge_x25519_pub,
        edge_node_id,
        edge_dial,
        ..
    } = invite
    else {
        return Err("not an online invite".into());
    };
    let dom = a.dom.as_str();
    let public = keygen(io, dom, opts.force)?;
    let request = build_claim_request(one_time_token, &public);
    let raw = claim.claim(&request).map_err(|e| format!("claim refused: {e}"))?;
    let bundle = EnrollBundle::from_bytes(&raw).map_err(|e| format!("bundle refused: {e:?}"))?;
    let epoch = opts.epoch.unwrap_or(bundle.current_epoch);
    let delegated = bundle.has_subca.then_some((
        bundle.user_cert.issuer_key_id(),
        bundle.subca_cert,
        bundle.subca_ed25519_pub,
    ));
    let dir = InlineAuthorityDir { root_kid: a.kid, root_ed25519_pub: a.ca_pub, delegated };
    let crl = match &opts.crl {
        Some((raw, _)) => verified_crl(raw, dom, &dir, epoch)?,
        None => RoaringCrl::default(),
    };
    verify_enroll_bundle_as(
        &bundle,
        dom,
        a.kid,
        &a.ca_pub,
        &crl,
        epoch,
        Some(&public),
        opts.role.leaf_roles(),
    )
    .map_err(|e| format!("certificate refused: {e:?}"))?;
    opts.role.check(&bundle.user_cert)?;
    if bundle.edge_cert.static_x25519_pub != *edge_x25519_pub
        || bundle.edge_cert.node_id != *edge_node_id
    {
        return Err("the bundle's gateway is not the invite's".into());
    }
    let wrapped = bundle
        .wrapped_psk
        .ok_or("the enrollment service sent no domain PSK; refusing (a vault must hold it)")?;
    let mut psk = wrap_psk(&wrapped, one_time_token, &public);
    let sub = delegated.map(|(_, c, p)| (c, p));
    let installed = install(
        io,
        a,
        epoch,
        opts.crl.as_ref().and_then(|(_, p)| p.as_deref()),
        &psk,
        Some(&bundle.edge_cert),
        &bundle.user_cert,
        sub.as_ref().map(|(c, p)| (c, p)),
    );
    psk.fill(0);
    std::hint::black_box(&psk);
    installed?;

    let mut stream = dial(edge_dial).map_err(|e| format!("gateway {edge_dial}: {e}"))?;
    let conv = io.rpc_open()?;
    let mut p = Params::new(dom, POP_SERVICE);
    p.framing = Framing::Raw;
    let keyspec = format!("node={}", hex(edge_node_id));
    p.keyspec = &keyspec;
    meshsession::handshake_with(&mut stream, RpcConv { io, conv }, meshsession::Role::Client, &p)
        .map_err(|e| {
        format!("proof of possession failed ({e}); the certificate will be revoked unclaimed")
    })?;
    finish(io, a, opts, &bundle.user_cert, public, true)
}

fn offline<F: FactotumIo>(
    io: &mut F,
    invite: &QrEnrollmentInvite,
    a: &Anchor,
    opts: &Options,
) -> Result<Report, String> {
    let QrEnrollmentInvite::OfflineBundle { user_cert, domain_psk, .. } = invite else {
        return Err("not an offline invite".into());
    };
    let dom = a.dom.as_str();
    let psk = domain_psk.ok_or("the offline invite carries no domain PSK; refusing")?;
    let public = pending_pub(io, dom)?
        .ok_or("no pending key: run auth/enroll -k first and give the authority its key")?;
    if user_cert.static_x25519_pub != public {
        return Err("the offline certificate is for another key".into());
    }
    let epoch = opts.epoch.unwrap_or(user_cert.valid_from_epoch());
    let dir = InlineAuthorityDir { root_kid: a.kid, root_ed25519_pub: a.ca_pub, delegated: None };
    let crl = match &opts.crl {
        Some((raw, _)) => verified_crl(raw, dom, &dir, epoch)?,
        None => RoaringCrl::default(),
    };
    verify_offline_invite(invite, &crl, epoch)
        .map_err(|e| format!("certificate refused: {e:?}"))?;
    opts.role.check(user_cert)?;
    let mut psk = psk;
    let installed = install(
        io,
        a,
        epoch,
        opts.crl.as_ref().and_then(|(_, p)| p.as_deref()),
        &psk,
        None,
        user_cert,
        None,
    );
    psk.fill(0);
    installed?;
    finish(io, a, opts, user_cert, public, false)
}

fn finish<F: FactotumIo>(
    io: &mut F,
    a: &Anchor,
    opts: &Options,
    cert: &MeshCert,
    public: [u8; 32],
    proved: bool,
) -> Result<Report, String> {
    if let Some(v) = &opts.vault {
        seal(io, &a.dom, v)?;
    }
    Ok(Report {
        dom: a.dom.clone(),
        role: opts.role,
        principal_uid: cert.principal_uid(),
        serial: cert.serial_id(),
        public,
        proved,
        vault: opts.vault.as_ref().map(|v| v.path.clone()),
        directory_request: directory_request(
            opts.role,
            &a.dom,
            opts.name.as_deref(),
            cert.principal_uid(),
        ),
    })
}

#[cfg(test)]
mod tests;
