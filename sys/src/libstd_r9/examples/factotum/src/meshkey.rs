//! In-factotum mesh enrollment keys (login step 6): keygen, certificate
//! install and sealing, all through `/mnt/factotum/ctl` in Harvey's
//! `key` syntax.
//!
//! * `key proto=mesh_id dom=<d> !priv? [force]` — factotum makes the X25519
//!   secret itself and holds it as a *pending* key,
//!   `proto=mesh_id dom=<d> role=enroll pub=<hex> !priv`.  `role=enroll`
//!   matches neither `role=client` nor `role=server`, so `noise_ik` never
//!   uses a key without a certificate.  A ctl read shows `pub=` and only
//!   `!priv?`.  A domain whose `mesh_id` already has a `cert=` is refused
//!   unless the line says `force`.
//! * `key proto=mesh_id dom=<d> cert=<hex> [role=client|server]
//!   [subca=<hex> subca_pub=<hex>]` (no `!priv`) — completes the pending
//!   key whose `pub=` the certificate binds, after verifying the certificate
//!   against the domain's `mesh_ca` (and the delegated authority when the
//!   bundle carried one) and its `mesh_crl`.  The completed key replaces
//!   every other `mesh_id` of the domain.  Installing the same certificate
//!   again is a no-op.
//! * `seal dom=<d> vault=<path> !passphrase=<p>` — writes the certified key,
//!   its trust anchor, the domain PSK and the CRL key as an `R9VAULT` vault
//!   (login step 4's format) that `unlock` opens.

use crypto::cert::{
    CertFlags, DalekEd25519, InlineAuthorityDir, MESH_CERT_LEN, MeshCert, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519};

use crate::attr::{Attr, AttrKind, AttrList};
use crate::env::Env;
use crate::keyring::{Key, zeroize_bytes, zeroize_string};
use crate::proto::ProtoKind;
use crate::proto::noise_ik::{find_key, hex32, load_crl, unhex};
use crate::rpc::CoreCtx;

/// The role a pending key carries until its certificate arrives.
pub const PENDING_ROLE: &str = "enroll";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mesh_ids<'a, E: Env>(ctx: &'a CoreCtx<'_, E>, dom: &'a str) -> impl Iterator<Item = &'a Key> {
    ctx.ring
        .keys()
        .iter()
        .filter(move |k| k.proto == ProtoKind::MeshId && k.attr.find_val("dom") == Some(dom))
}

fn is_pending(key: &Key) -> bool {
    key.attr.find_val("role") == Some(PENDING_ROLE)
}

fn dom_pattern(dom: &str) -> AttrList {
    let mut pat = AttrList::new();
    pat.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    pat.push(AttrKind::Nameval, "dom", dom);
    pat
}

/// Whether a ctl `key` line is an enrollment request this module answers.
pub fn wants(proto: &str, pubattr: &AttrList, privattr: &AttrList) -> bool {
    if proto != ProtoKind::MeshId.name() {
        return false;
    }
    let asks_priv = privattr.0.iter().any(|a| a.name == "!priv" && a.kind == AttrKind::Query);
    let has_priv = privattr.find("!priv").is_some();
    asks_priv || (!has_priv && pubattr.find("cert").is_some())
}

/// Run a ctl `key` line [`wants`] accepted.
pub fn ctl_key<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    pubattr: AttrList,
    privattr: AttrList,
) -> Result<(), String> {
    if privattr.0.iter().any(|a| a.name == "!priv" && a.kind == AttrKind::Query) {
        keygen(ctx, pubattr, privattr)
    } else {
        install(ctx, pubattr)
    }
}

fn keygen<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    mut pubattr: AttrList,
    privattr: AttrList,
) -> Result<(), String> {
    let dom = pubattr.find_val("dom").ok_or("keygen: dom not specified")?.to_string();
    if privattr.0.iter().any(|a| a.name != "!priv") {
        return Err("keygen: only !priv? may be private".into());
    }
    for refused in ["cert", "pub"] {
        if pubattr.find(refused).is_some() {
            return Err(format!("keygen: {refused}= is factotum's to set"));
        }
    }
    if pubattr.find_val("role").is_some_and(|r| r != PENDING_ROLE) {
        return Err("keygen: role= is set when the certificate is installed".into());
    }
    let force = pubattr.find("force").is_some();
    pubattr.del("force");
    pubattr.del("role");
    if !force && mesh_ids(ctx, &dom).any(|k| !is_pending(k) && k.attr.find("cert").is_some()) {
        return Err(format!("keygen: dom {dom} already has a certified mesh_id; force re-enrolls"));
    }
    // `role` matches as a default in a pattern, so each pending key goes by its pub=.
    let stale: Vec<String> = mesh_ids(ctx, &dom)
        .filter(|k| is_pending(k))
        .filter_map(|k| k.attr.find_val("pub").map(str::to_string))
        .collect();
    for public in stale {
        let mut pat = dom_pattern(&dom);
        pat.push(AttrKind::Nameval, "pub", public);
        ctx.ring.del_keys(&pat);
    }

    let mut secret = [0u8; 32];
    ctx.env.fill_random(&mut secret);
    let public = X25519.pubkey_from_secret(&secret);
    if public == [0u8; 32] {
        zeroize_bytes(&mut secret);
        return Err("keygen: the random source failed".into());
    }
    let mut attr = AttrList::new();
    attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    attr.0.extend(pubattr.0.into_iter().filter(|a| a.name != "proto"));
    attr.push(AttrKind::Nameval, "role", PENDING_ROLE);
    attr.push(AttrKind::Nameval, "pub", hex(&public));
    let mut private = AttrList::new();
    private.push(AttrKind::Nameval, "!priv", hex(&secret));
    zeroize_bytes(&mut secret);
    ctx.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
    Ok(())
}

struct Anchor {
    kid: Option<u16>,
    pubkey: [u8; 32],
    epoch: u16,
}

fn anchor<E: Env>(ctx: &CoreCtx<'_, E>, dom: &str) -> Result<Anchor, String> {
    let ca = find_key(ctx, ProtoKind::MeshCa, dom, "")
        .ok_or_else(|| format!("no mesh_ca key for dom {dom}"))?;
    let pubkey = hex32(ca.attr.find_val("pub")).ok_or("mesh_ca has no valid pub")?;
    let kid = match ca.attr.find_val("kid") {
        Some(v) => Some(v.parse::<u16>().map_err(|_| "mesh_ca kid is not a u16")?),
        None => None,
    };
    let epoch = ca.attr.find_val("epoch").and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok(Anchor { kid, pubkey, epoch })
}

fn parse_cert(hex_cert: &str, what: &str) -> Result<MeshCert, String> {
    let bytes = unhex(hex_cert).ok_or_else(|| format!("{what} is not hex"))?;
    if bytes.len() != MESH_CERT_LEN {
        return Err(format!("{what} is not {MESH_CERT_LEN} bytes"));
    }
    MeshCert::from_bytes(&bytes).map_err(|e| format!("{what}: {e:?}"))
}

fn install<E: Env>(ctx: &mut CoreCtx<'_, E>, mut pubattr: AttrList) -> Result<(), String> {
    let dom = pubattr.find_val("dom").ok_or("install: dom not specified")?.to_string();
    let cert_hex = pubattr.find_val("cert").ok_or("install: cert not specified")?.to_string();
    let cert = parse_cert(&cert_hex, "install: cert")?;
    let role = pubattr.find_val("role").map(str::to_string);
    if let Some(r) = role.as_deref()
        && r != "client"
        && r != "server"
    {
        return Err(format!("install: unknown role {r}"));
    }
    let subca = match (pubattr.find_val("subca"), pubattr.find_val("subca_pub")) {
        (Some(c), Some(p)) => Some((
            parse_cert(c, "install: subca")?,
            hex32(Some(p)).ok_or("install: subca_pub is not 32 hex bytes")?,
        )),
        (None, None) => None,
        _ => return Err("install: subca and subca_pub go together".into()),
    };
    for transient in ["subca", "subca_pub", "cert", "role", "pub"] {
        pubattr.del(transient);
    }

    let public = cert.static_x25519_pub;
    let pub_hex = hex(&public);
    let already = mesh_ids(ctx, &dom).any(|k| {
        !is_pending(k)
            && k.attr.find_val("cert") == Some(cert_hex.as_str())
            && k.attr.find_val("role") == role.as_deref()
    });
    let Some(pending) =
        mesh_ids(ctx, &dom).find(|k| is_pending(k) && k.attr.find_val("pub") == Some(&pub_hex))
    else {
        if already {
            return Ok(());
        }
        return Err("install: no pending mesh_id holds the certificate's key".into());
    };
    let pending = pending.clone();

    if cert.domain_hash != hash_auth_domain(&dom) {
        return Err(format!("install: the certificate is not for dom {dom}"));
    }
    if cert.cert_flags & CertFlags::NODE == 0 || cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Err("install: a mesh_id certificate is NODE and never AUTHORITY".into());
    }
    let mut secret = hex32(pending.privattr.find_val("!priv")).ok_or("install: bad pending key")?;
    let derived = X25519.pubkey_from_secret(&secret);
    zeroize_bytes(&mut secret);
    if derived != public {
        return Err("install: the pending key does not match its pub".into());
    }
    let ca = anchor(ctx, &dom).map_err(|e| format!("install: {e}"))?;
    let crl = load_crl(ctx, &dom, &ca.pubkey).map_err(|e| format!("install: {e}"))?;
    let domain = hash_auth_domain(&dom);
    let verified = match subca {
        None => cert
            .verify(
                &DalekEd25519,
                &crl,
                &domain,
                &ca.pubkey,
                CertFlags::NODE,
                ca.epoch,
                Some(&public),
            )
            .map(|_| ()),
        Some((sub, sub_pub)) => {
            let root_kid = ca.kid.ok_or("install: a delegated certificate needs mesh_ca kid=")?;
            let dir = InlineAuthorityDir {
                root_kid,
                root_ed25519_pub: ca.pubkey,
                delegated: Some((cert.issuer_key_id(), sub, sub_pub)),
            };
            cert.verify_chain(
                &DalekEd25519,
                &crl,
                &dir,
                &domain,
                CertFlags::NODE,
                ca.epoch,
                Some(&public),
            )
            .map(|_| ())
        }
    };
    verified.map_err(|e| format!("install: certificate refused: {e:?}"))?;

    let mut attr = AttrList::new();
    attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    let carried =
        pending.attr.0.iter().filter(|a| !matches!(a.name.as_str(), "proto" | "role" | "pub"));
    attr.0.extend(carried.cloned());
    for a in pubattr.0 {
        if attr.find(&a.name).is_none() {
            attr.0.push(a);
        }
    }
    if let Some(r) = role {
        attr.push(AttrKind::Nameval, "role", r);
    }
    attr.del("epoch");
    attr.push(AttrKind::Nameval, "epoch", ca.epoch.to_string());
    attr.push(AttrKind::Nameval, "pub", pub_hex);
    attr.push(AttrKind::Nameval, "cert", cert_hex);
    let private = AttrList(pending.privattr.0.iter().map(Attr::clone).collect());
    ctx.ring.del_keys(&dom_pattern(&dom));
    ctx.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
    Ok(())
}

fn key_line(key: &Key) -> String {
    let mut line = format!("key {}", key.attr.fmt_attrs());
    if !key.privattr.is_empty() {
        line.push(' ');
        line.push_str(&key.privattr.fmt_attrs());
    }
    line.push('\n');
    line
}

/// ctl `seal dom=<d> vault=<path> !passphrase=<p>`: write the domain's
/// certified `mesh_id`, its `mesh_ca`, every `mesh_peer` (the domain PSK
/// among them) and its `mesh_crl` as a [`crate::vault`] `R9VAULT` file that
/// ctl `unlock` and `factotum -v` open.  A domain without a PSK
/// (`mesh_peer` with `!psk` and no `node=`) is refused: a vault must carry
/// it (owner decision, 2026-12-16).
pub fn ctl_seal<E: Env>(ctx: &mut CoreCtx<'_, E>, rest: &str) -> Result<(), String> {
    let mut args = AttrList::parse(rest);
    let result = seal_with(ctx, &args);
    for a in args.0.iter_mut() {
        zeroize_string(&mut a.val);
    }
    result
}

fn seal_with<E: Env>(ctx: &mut CoreCtx<'_, E>, args: &AttrList) -> Result<(), String> {
    let dom = args.find_val("dom").ok_or("seal: dom not specified")?.to_string();
    let path = args.find_val("vault").ok_or("seal: vault not specified")?.to_string();
    let pass = args.find_val("!passphrase").ok_or("seal: no !passphrase=")?;
    if pass.is_empty() {
        return Err("seal: the passphrase is empty".into());
    }
    let id = mesh_ids(ctx, &dom)
        .find(|k| !is_pending(k) && k.attr.find("cert").is_some())
        .cloned()
        .ok_or_else(|| format!("seal: dom {dom} has no certified mesh_id"))?;
    let of_dom = |p: ProtoKind| -> Vec<Key> {
        ctx.ring
            .keys()
            .iter()
            .filter(|k| k.proto == p && k.attr.find_val("dom") == Some(dom.as_str()))
            .cloned()
            .collect()
    };
    let ca = of_dom(ProtoKind::MeshCa);
    if ca.is_empty() {
        return Err(format!("seal: no mesh_ca key for dom {dom}"));
    }
    let peers = of_dom(ProtoKind::MeshPeer);
    if !peers.iter().any(|k| k.attr.find("node").is_none() && k.privattr.find("!psk").is_some()) {
        return Err(format!("seal: dom {dom} has no domain PSK (mesh_peer !psk); not sealing"));
    }
    let crls = of_dom(ProtoKind::MeshCrl);
    let mut text = String::new();
    for key in ca.iter().chain(std::iter::once(&id)).chain(&peers).chain(&crls) {
        text.push_str(&key_line(key));
    }
    let mut salt = [0u8; crate::vault::SALT_LEN];
    let mut nonce = [0u8; crate::vault::NONCE_LEN];
    ctx.env.fill_random(&mut salt);
    ctx.env.fill_random(&mut nonce);
    let kdf = ctx.env.vault_kdf();
    let sealed = crate::vault::seal(pass.as_bytes(), text.as_bytes(), kdf, salt, nonce);
    zeroize_string(&mut text);
    let sealed = sealed.map_err(|e| format!("seal: {e}"))?;
    ctx.env.write_file(&path, &sealed).map_err(|e| format!("seal: {e}"))
}

#[cfg(test)]
#[path = "meshkey_tests.rs"]
mod tests;
