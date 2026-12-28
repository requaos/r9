//! `auth/enroll`: canonical domain identity enrollment (login step 6).
//!
//! 1. Factotum makes the X25519 key itself (`key proto=mesh_id dom=<d> !priv?`);
//!    this program only ever reads its public half.
//! 2. The 80-byte claim goes to the domain's enrollment service.
//! 3. The returned `R9ENROL\0` bundle is verified against the invitation's
//!    pinned root, the fresh canonical CRL, current epoch and pending key.
//! 4. Factotum installs the trust anchor, PSK, gateway peer and canonical
//!    `R9CRED\0\0` credential.
//! 5. Proof of possession completes over the authenticated gateway handshake.
//! 6. Factotum seals the identity into the canonical `R9VAULT\0` vault.

#![forbid(unsafe_code)]

pub mod pop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod provision;

use std::io::{Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crypto::identity::{Certificate, CrlState, Principal, RootPin, Subject, VerifiedCrl};
use factotum::attr::AttrList;
use factotum::login::FactotumIo;
use meshsession::RpcLine;
use r9_9p::client::Client;
use r9term_proto::enrollment::{
    EnrollmentQr, EnrollmentTrust, ParsedBundle, QrKind, build_claim_request, wrap_psk,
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

    fn check(self, cert: &Certificate) -> Result<(), String> {
        match (self, cert.fields.subject) {
            (Role::Node, Subject::Node) => Ok(()),
            (Role::User, Subject::User(_)) => Ok(()),
            (Role::Node, Subject::User(_)) => {
                Err("a node enrollment got a user certificate".into())
            }
            (Role::User, Subject::Node) => {
                Err("a user enrollment got a node certificate".into())
            }
            (_, Subject::Authority(_)) => {
                Err("the authority issued an AUTHORITY certificate".into())
            }
        }
    }
}

/// The one claim exchange: 80 bytes in, the canonical bundle out.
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
        let mut out = vec![0u8; 264 * 1024];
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
    let out = if answer { c.read(1, 0, 264 * 1024).map_err(e)? } else { Vec::new() };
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

/// A local canonical CRL file and its trusted publication time.
pub struct CrlSource {
    pub bytes: Vec<u8>,
    pub published_unix: u64,
    pub path: Option<String>,
}

/// One enrollment's settings.
pub struct Options {
    pub role: Role,
    /// The login name a user enrollment asks the directory for.
    pub name: Option<String>,
    /// Re-enroll a domain that already has a certified key.
    pub force: bool,
    /// The domain's canonical CRL and the path factotum reads it at.
    pub crl: Option<CrlSource>,
    /// Validity/epoch floor, when the caller knows better than the CRL.
    pub epoch: Option<u16>,
    /// `None` keeps the identity in factotum's memory only.
    pub vault: Option<VaultTarget>,
}

/// What an enrollment did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub dom: String,
    pub role: Role,
    pub principal_uid: u64,
    pub serial: u64,
    pub public: [u8; 32],
    /// The gateway confirmed the first handshake to enrollsrv.
    pub proved: bool,
    pub vault: Option<String>,
    /// What the domain authority must run so a user can log in.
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
    pin: RootPin,
}

/// Refuse a factotum that trusts another authority for `dom`, and say
/// whether it needs the invite's anchor.
fn anchor_needed<F: FactotumIo>(io: &mut F, a: &Anchor) -> Result<bool, String> {
    let cas = listed(io, "mesh_ca", &a.dom)?;
    let pubkey = a.pin.key.ed25519_pub;
    if cas.is_empty() {
        return Ok(true);
    }
    if cas.iter().any(|k| k.find_val("pub").and_then(unhex32) != Some(pubkey)) {
        return Err(format!("factotum trusts another authority for dom {}", a.dom));
    }
    Ok(false)
}

/// Install the trust anchor, CRL, PSK, gateway peer and canonical credential.
#[allow(clippy::too_many_arguments)]
fn install<F: FactotumIo>(
    io: &mut F,
    a: &Anchor,
    epoch: u16,
    crl_path: Option<&str>,
    psk: &[u8; 32],
    gateway: &Certificate,
    gateway_credential: &[u8],
    credential: &[u8],
) -> Result<(), String> {
    let dom = &a.dom;
    let ctl = |io: &mut F, line: &str| io.ctl_write(line).map_err(|e| format!("factotum: {e}"));
    if anchor_needed(io, a)? {
        ctl(
            io,
            &format!(
                "key proto=mesh_ca dom={dom} kid={} epoch={epoch} pub={}",
                a.pin.key.kid,
                hex(&a.pin.key.ed25519_pub)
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
    lines.push(format!(
        "key proto=mesh_peer dom={dom} node={} rs={} !psk={psk_hex}",
        hex(&gateway.fields.node_id().0),
        hex(&gateway.fields.static_x25519_pub)
    ));
    wipe_string(&mut psk_hex);
    let mut result = Ok(());
    for line in &mut lines {
        if result.is_ok() {
            result = ctl(io, line);
        }
        wipe_string(line);
    }
    result?;
    let _ = gateway_credential;
    let mut line = format!("key proto=mesh_id dom={dom} cred={}", hex(credential));
    let r = ctl(io, &line);
    wipe_string(&mut line);
    r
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

fn directory_request(role: Role, dom: &str, name: Option<&str>, uid: u64) -> Option<String> {
    (role == Role::User).then(|| {
        format!(
            "authority must publish a signed R9US directory entry for dom={dom} user={} uid={uid}",
            name.unwrap_or("<login name>")
        )
    })
}

fn crl_state(pin: &RootPin, source: &CrlSource, now_unix: u64) -> Result<CrlState, String> {
    let verified = VerifiedCrl::verify(&source.bytes, pin, source.published_unix)
        .map_err(|e| format!("CRL refused: {e:?}"))?;
    let mut state = CrlState::default();
    state.publish(verified, now_unix).map_err(|e| format!("CRL refused: {e:?}"))?;
    Ok(state)
}

/// Enroll from a scanned canonical online invitation.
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
    let invite = EnrollmentQr::from_uri(uri).map_err(|e| format!("invite refused: {e:?}"))?;
    check_dom(invite.domain())?;
    let QrKind::OnlineTicket { one_time_token, enroll_endpoint, .. } = invite.kind() else {
        return Err("offline verification QR requires auth/enroll stage with the enrollment file"
            .into());
    };
    let _ = enroll_endpoint;
    let a = Anchor { dom: invite.domain().to_string(), pin: *invite.anchor() };
    anchor_needed(io, &a)?;
    let dom = a.dom.as_str();
    let public = keygen(io, dom, opts.force)?;
    let request = build_claim_request(one_time_token, &public);
    let raw = claim.claim(&request).map_err(|e| format!("claim refused: {e}"))?;
    let bundle = ParsedBundle::from_bytes(&raw).map_err(|e| format!("bundle refused: {e:?}"))?;
    if bundle.root() != &a.pin {
        return Err("bundle root does not match the invitation anchor".into());
    }
    let now_unix =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| "clock")?.as_secs();
    let source = opts.crl.as_ref().ok_or("canonical enrollment requires a fresh CRL")?;
    let crl = crl_state(&a.pin, source, now_unix)?;
    let trust = EnrollmentTrust {
        pin: &a.pin,
        crl: &crl,
        now_unix,
        epoch_floor: opts.epoch.unwrap_or(0),
        user_x25519_pub: &public,
    };
    let verified = bundle
        .verify_online(&invite, &trust)
        .map_err(|e| format!("certificate refused: {e:?}"))?;
    opts.role.check(verified.user().leaf())?;
    let wrapped = verified
        .wrapped_psk()
        .ok_or("the enrollment service sent no domain PSK; refusing (a vault must hold it)")?;
    let mut psk = wrap_psk(&wrapped.0, one_time_token, &public);
    let (credential, gateway_credential) = verified.credential_bytes();
    let installed = install(
        io,
        &a,
        verified.verified_at_epoch(),
        source.path.as_deref(),
        &psk,
        verified.gateway().leaf(),
        gateway_credential,
        credential,
    );
    psk.fill(0);
    std::hint::black_box(&psk);
    installed?;

    let mut stream = dial(invite.gateway()).map_err(|e| format!("gateway {}: {e}", invite.gateway()))?;
    let conv = io.rpc_open()?;
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(60);
    let exchange = meshsession::segmented::Exchange::new(&mut stream, deadline, &stop);
    let rpc = meshsession::line_rpc(RpcConv { io, conv }, 4096).map_err(str::to_string)?;
    let params = format!("profile={dom}");
    let (pending, msg1) = rpc.client(&params)?;
    let (msg2, _h0) = exchange.raw_client(POP_SERVICE, "enroll", &msg1)?;
    let done = pending.finish(&msg2)?;
    if done.len() != 80 || done[..32] == [0; 32] || done[32..64] == [0; 32] {
        return Err("proof of possession returned an invalid result".into());
    }
    let (principal_uid, serial) = match verified.user().principal() {
        Principal::User(_, uid) => (uid.get(), verified.user().leaf().fields.reference.serial.get()),
        _ => return Err("expected named user credential".into()),
    };
    finish(io, &a, opts, principal_uid, serial, public, true)
}

fn finish<F: FactotumIo>(
    io: &mut F,
    a: &Anchor,
    opts: &Options,
    principal_uid: u64,
    serial: u64,
    public: [u8; 32],
    proved: bool,
) -> Result<Report, String> {
    if let Some(v) = &opts.vault {
        seal(io, &a.dom, v)?;
    }
    Ok(Report {
        dom: a.dom.clone(),
        role: opts.role,
        principal_uid,
        serial,
        public,
        proved,
        vault: opts.vault.as_ref().map(|v| v.path.clone()),
        directory_request: directory_request(
            opts.role,
            &a.dom,
            opts.name.as_deref(),
            principal_uid,
        ),
    })
}

#[cfg(test)]
mod tests;
