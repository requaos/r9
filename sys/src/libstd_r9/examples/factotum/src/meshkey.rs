//! Canonical in-factotum mesh identity keys: keygen, credential install,
//! protected profile unlock, and sealing. Secrets never leave the private
//! attribute or protected vault plaintext; ctl lists only masked names.

use crypto::beacon::BeaconKeyPop;
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{
    AuthorityKey, Domain, IssuerId, KeyId, MAX_CREDENTIAL_LEN, ParsedCredential, RootPin, Serial,
    Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;

use crate::attr::{AttrKind, AttrList};
use crate::crlview;
use crate::env::Env;
use crate::keyring::{Key, zeroize_bytes, zeroize_string};
use crate::proto::ProtoKind;
use crate::proto::noise_ik::{find_key, hex32, unhex};
use crate::rpc::CoreCtx;

/// The role a pending key carries until its canonical credential arrives.
pub const PENDING_ROLE: &str = "enroll";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn key32(value: &str) -> Option<[u8; 32]> {
    lower_hex(value, 64).then(|| hex32(Some(value)))?
}

pub(crate) fn canonical_credential_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() > MAX_CREDENTIAL_LEN {
        return Err("exceeds the canonical credential bound".into());
    }
    if bytes.len() < 16 || &bytes[..8] != b"R9CRED\0\0" {
        return Err("not a canonical R9CRED\\0\\0 credential".into());
    }
    let parsed = ParsedCredential::from_bytes(bytes).map_err(|e| format!("{e:?}"))?;
    let canonical = parsed.to_bytes().map_err(|e| format!("{e:?}"))?;
    if canonical != bytes {
        return Err("not canonical R9CRED\\0\\0 bytes".into());
    }
    Ok(bytes.to_vec())
}

pub(crate) fn credential_from_bytes(
    bytes: &[u8],
) -> Result<(Vec<u8>, ParsedCredential), String> {
    let canonical = canonical_credential_bytes(bytes)?;
    let parsed = ParsedCredential::from_bytes(&canonical).map_err(|e| format!("{e:?}"))?;
    Ok((canonical, parsed))
}

/// Resolve exact canonical credential bytes from a key carrying either full
/// `cred=<hex>` or a digest `cred=<64hex>` with a `path=` companion file.
pub(crate) fn credential_bytes_from_key<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    key: &Key,
) -> Result<Vec<u8>, String> {
    let Some(cred) = key.attr.find_val("cred") else {
        let path = key
            .attr
            .find_val("path")
            .or_else(|| key.attr.find_val("cred_path"))
            .ok_or("mesh key has no cred=")?;
        let bytes = ctx.env.read_file(path).map_err(|e| format!("companion read failed: {e}"))?;
        return canonical_credential_bytes(&bytes);
    };
    if lower_hex(cred, 64) {
        let digest = unhex(cred).ok_or("mesh key has malformed cred= digest")?;
        let path = key
            .attr
            .find_val("path")
            .or_else(|| key.attr.find_val("cred_path"))
            .ok_or("mesh key cred= digest has no path=")?;
        let bytes = ctx.env.read_file(path).map_err(|e| format!("companion read failed: {e}"))?;
        if blake3_hash(&bytes).as_slice() != digest.as_slice() {
            return Err("companion credential digest mismatch".into());
        }
        canonical_credential_bytes(&bytes)
    } else {
        let bytes = unhex(cred).ok_or("mesh key cred= is not hex")?;
        canonical_credential_bytes(&bytes)
    }
}

pub(crate) fn credential_for_key<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    key: &Key,
) -> Result<(Vec<u8>, ParsedCredential), String> {
    let bytes = credential_bytes_from_key(ctx, key)?;
    let parsed = ParsedCredential::from_bytes(&bytes).map_err(|e| format!("{e:?}"))?;
    Ok((bytes, parsed))
}

/// Parse the canonical `mesh_ca` pin grammar:
/// `proto=mesh_ca dom=<d> issuer=<32 lowercase hex> kid=<u16> pub=<64 lowercase hex> [epoch=<u16>]`.
pub(crate) fn root_pin_from_attrs(
    attrs: &AttrList,
    dom: &str,
) -> Result<(RootPin, u16), String> {
    if attrs.find_val("proto").is_some_and(|p| p != ProtoKind::MeshCa.name()) {
        return Err("mesh_ca requires proto=mesh_ca".into());
    }
    if attrs.find_val("dom") != Some(dom) {
        return Err(format!("mesh_ca is not for dom {dom}"));
    }
    let issuer_text = attrs
        .find_val("issuer")
        .ok_or_else(|| format!("mesh_ca for dom {dom} has no canonical issuer="))?;
    let issuer_id: IssuerId = issuer_text
        .parse()
        .map_err(|_| format!("mesh_ca for dom {dom} has invalid issuer={issuer_text}"))?;
    let kid_text = attrs
        .find_val("kid")
        .ok_or_else(|| format!("mesh_ca for dom {dom} has no kid="))?;
    let kid: KeyId = kid_text
        .parse()
        .map_err(|_| format!("mesh_ca for dom {dom} has invalid kid={kid_text}"))?;
    let pub_text = attrs
        .find_val("pub")
        .ok_or_else(|| format!("mesh_ca for dom {dom} has no pub="))?;
    let ed25519_pub = key32(pub_text)
        .ok_or_else(|| format!("mesh_ca for dom {dom} has invalid pub={pub_text}"))?;
    if ed25519_pub == [0; 32] {
        return Err(format!("mesh_ca for dom {dom} has zero pub"));
    }
    let epoch = match attrs.find_val("epoch") {
        Some(v) => v.parse::<u16>().map_err(|_| format!("mesh_ca epoch={v} is not a u16"))?,
        None => 0,
    };
    Ok((
        RootPin {
            domain: Domain::from_name(dom),
            key: AuthorityKey { issuer_id, kid, ed25519_pub },
        },
        epoch,
    ))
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

/// Whether a ctl `key` line is handled by this module.
pub fn wants(proto: &str, pubattr: &AttrList, privattr: &AttrList) -> bool {
    if proto != ProtoKind::MeshId.name() {
        return false;
    }
    let asks_priv = privattr.0.iter().any(|a| {
        matches!(a.name.as_str(), "!priv" | "!sign") && a.kind == AttrKind::Query
    });
    asks_priv || pubattr.find("cert").is_some() || pubattr.find("cred").is_some()
}

/// Run a ctl `key` line [`wants`] accepted.
pub fn ctl_key<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    pubattr: AttrList,
    privattr: AttrList,
) -> Result<(), String> {
    let asks = privattr.0.iter().any(|a| {
        matches!(a.name.as_str(), "!priv" | "!sign") && a.kind == AttrKind::Query
    });
    if asks {
        keygen(ctx, pubattr, privattr)
    } else {
        install(ctx, pubattr, privattr)
    }
}

fn keygen<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    mut pubattr: AttrList,
    privattr: AttrList,
) -> Result<(), String> {
    let dom = pubattr.find_val("dom").ok_or("keygen: dom not specified")?.to_string();
    if privattr
        .0
        .iter()
        .any(|a| a.kind != AttrKind::Query || !matches!(a.name.as_str(), "!priv" | "!sign"))
    {
        return Err("keygen: only !priv? and !sign? may be private".into());
    }
    for refused in [
        "cert", "cred", "pub", "sign", "issuer", "serial", "uid", "node", "kid", "valid_from",
        "expires", "parent_issuer", "parent_serial",
    ] {
        if pubattr.find(refused).is_some() {
            return Err(format!("keygen: {refused}= is factotum's to set"));
        }
    }
    if pubattr.find_val("role").is_some_and(|r| r != PENDING_ROLE) {
        return Err("keygen: role= is set when the credential is installed".into());
    }
    let force = pubattr.find("force").is_some();
    pubattr.del("force");
    pubattr.del("role");
    if !force && mesh_ids(ctx, &dom).any(|k| !is_pending(k) && k.attr.find("cred").is_some()) {
        return Err(format!("keygen: dom {dom} already has a certified mesh_id; force re-enrolls"));
    }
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
    let mut sign_seed = [0u8; 32];
    ctx.env.fill_random(&mut secret);
    ctx.env.fill_random(&mut sign_seed);
    let public = X25519.pubkey_from_secret(&secret);
    let sign_public = DalekEd25519.pubkey_from_seed(&sign_seed);
    if public == [0u8; 32]
        || sign_public == [0u8; 32]
        || secret == [0u8; 32]
        || sign_seed == [0u8; 32]
        || secret == sign_seed
    {
        zeroize_bytes(&mut secret);
        zeroize_bytes(&mut sign_seed);
        return Err("keygen: the random source failed".into());
    }
    let mut attr = AttrList::new();
    attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    attr.0.extend(pubattr.0.into_iter().filter(|a| a.name != "proto"));
    attr.push(AttrKind::Nameval, "role", PENDING_ROLE);
    attr.push(AttrKind::Nameval, "pub", hex(&public));
    attr.push(AttrKind::Nameval, "sign", hex(&sign_public));
    let mut private = AttrList::new();
    private.push(AttrKind::Nameval, "!priv", hex(&secret));
    private.push(AttrKind::Nameval, "!sign", hex(&sign_seed));
    zeroize_bytes(&mut secret);
    zeroize_bytes(&mut sign_seed);
    ctx.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
    Ok(())
}

fn parse_credential_hex(hex_text: &str, what: &str) -> Result<ParsedCredential, String> {
    let bytes = unhex(hex_text).ok_or_else(|| format!("{what} is not hex"))?;
    if bytes.len() > MAX_CREDENTIAL_LEN {
        return Err(format!("{what} exceeds the canonical credential bound"));
    }
    if bytes.len() >= 8 && &bytes[..8] == b"R9CRED\0\0" {
        let parsed = ParsedCredential::from_bytes(&bytes).map_err(|e| format!("{what}: {e:?}"))?;
        if parsed.to_bytes().map_err(|e| format!("{what}: {e:?}"))? != bytes {
            return Err(format!("{what} is not canonical R9CRED\\0\\0 bytes"));
        }
        Ok(parsed)
    } else {
        Err(format!("{what} is not a canonical R9CRED\\0\\0 credential"))
    }
}

fn install<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    mut pubattr: AttrList,
    privattr: AttrList,
) -> Result<(), String> {
    let dom = pubattr.find_val("dom").ok_or("install: dom not specified")?.to_string();
    let role = pubattr.find_val("role").map(str::to_string);
    if let Some(r) = role.as_deref()
        && r != "client"
        && r != "server"
    {
        return Err(format!("install: unknown role {r}"));
    }
    let explicit = if privattr.0.is_empty() {
        None
    } else {
        if role.as_deref() != Some("server")
            || privattr
                .0
                .iter()
                .any(|a| a.kind != AttrKind::Nameval || !matches!(a.name.as_str(), "!priv" | "!sign"))
        {
            return Err(
                "install: private attributes are refused; factotum keeps the pending seeds".into(),
            );
        }
        let priv_hex = privattr
            .find_val("!priv")
            .ok_or("install: private attributes require both !priv and !sign")?;
        let sign_hex = privattr
            .find_val("!sign")
            .ok_or("install: private attributes require both !priv and !sign")?;
        let mut secret = key32(priv_hex).ok_or("install: malformed !priv seed")?;
        let mut sign_seed = key32(sign_hex).ok_or("install: malformed !sign seed")?;
        let public = X25519.pubkey_from_secret(&secret);
        let beacon_public = DalekEd25519.pubkey_from_seed(&sign_seed);
        zeroize_bytes(&mut secret);
        zeroize_bytes(&mut sign_seed);
        Some((priv_hex.to_string(), sign_hex.to_string(), public, beacon_public))
    };
    if pubattr.find("subca").is_some() || pubattr.find("subca_pub").is_some() {
        return Err("install: legacy subca= fields refused; use a canonical R9CRED credential".into());
    }
    if pubattr.find("pub").is_some() || pubattr.find("sign").is_some() {
        return Err("install: pub= and sign= are factotum's to set".into());
    }
    let cred_hex = pubattr
        .find_val("cred")
        .or_else(|| pubattr.find_val("cert"))
        .ok_or("install: canonical cred= not specified")?
        .to_string();
    let credential = parse_credential_hex(&cred_hex, "install: credential")?;
    let canonical_bytes = credential.to_bytes().map_err(|e| format!("install: {e:?}"))?;
    if unhex(&cred_hex).as_deref() != Some(canonical_bytes.as_slice()) {
        return Err("install: credential is not canonical R9CRED\\0\\0 bytes".into());
    }
    let leaf = credential.leaf();
    if leaf.fields.reference.domain != Domain::from_name(&dom) {
        return Err(format!("install: the credential is not for dom {dom}"));
    }
    if matches!(leaf.fields.subject, Subject::Authority(_)) {
        return Err("install: author's authority credential cannot be a mesh_id".into());
    }
    for transient in ["cert", "cred", "role", "pub", "sign", "gateway"] {
        pubattr.del(transient);
    }
    let public = leaf.fields.static_x25519_pub;
    let pub_hex = hex(&public);
    let beacon_public = *leaf
        .fields
        .beacon_signing_pub()
        .ok_or("install: credential has no beacon signing key")?;
    let sign_hex = hex(&beacon_public);
    let already = mesh_ids(ctx, &dom).any(|k| {
        !is_pending(k)
            && k.attr.find_val("cred") == Some(cred_hex.as_str())
            && k.attr.find_val("role") == role.as_deref()
    });
    if already {
        return Ok(());
    }
    let pending = match mesh_ids(ctx, &dom)
        .find(|k| is_pending(k) && k.attr.find_val("pub") == Some(&pub_hex))
        .cloned()
    {
        Some(pending) => pending,
        None => {
            let Some((priv_hex, seed_sign_hex, explicit_pub, explicit_sign)) = explicit else {
                return Err("install: no pending mesh_id holds the credential's pub".into());
            };
            if explicit_pub != public || explicit_sign != beacon_public {
                return Err("install: explicit seeds do not match the credential".into());
            }
            let mut attr = AttrList::new();
            attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
            attr.push(AttrKind::Nameval, "dom", &dom);
            attr.push(AttrKind::Nameval, "role", "server");
            attr.push(AttrKind::Nameval, "pub", &pub_hex);
            attr.push(AttrKind::Nameval, "sign", &sign_hex);
            let mut private = AttrList::new();
            private.push(AttrKind::Nameval, "!priv", &priv_hex);
            private.push(AttrKind::Nameval, "!sign", &seed_sign_hex);
            crate::keyring::Key {
                id: crate::keyring::KeyId(0),
                proto: ProtoKind::MeshId,
                attr,
                privattr: private,
                des_key: None,
                successes: 0,
            }
        }
    };
    if pending.attr.find_val("sign") != Some(sign_hex.as_str()) {
        return Err("install: the pending key sign does not match its credential".into());
    }
    let Some(priv_hex) = pending.privattr.find_val("!priv") else {
        return Err("install: pending mesh_id has no !priv seed".into());
    };
    let Some(mut secret) = key32(priv_hex) else {
        return Err("install: pending mesh_id has a bad !priv seed".into());
    };
    let derived = X25519.pubkey_from_secret(&secret);
    zeroize_bytes(&mut secret);
    if derived != public {
        return Err("install: the pending key does not match its pub".into());
    }
    let Some(sign_seed_hex) = pending.privattr.find_val("!sign") else {
        return Err("install: pending mesh_id has no !sign seed".into());
    };
    let Some(mut sign_seed) = key32(sign_seed_hex) else {
        return Err("install: pending mesh_id has a bad !sign seed".into());
    };
    let derived_sign = DalekEd25519.pubkey_from_seed(&sign_seed);
    zeroize_bytes(&mut sign_seed);
    if derived_sign != beacon_public {
        return Err("install: the pending key !sign does not match its credential".into());
    }
    let (pin, ca_epoch, view, state) =
        crlview::load_for(ctx, &dom).map_err(|e| format!("install: {e}"))?;
    let now = ctx.env.now_unix();
    let fresh = state.fresh(now).map_err(|e| format!("install: CRL refused: {e:?}"))?;
    let epoch = view.epoch(ca_epoch);
    credential
        .verify(&pin, &public, epoch, &fresh)
        .map_err(|e| format!("install: credential refused: {e:?}"))?;

    let mut attr = AttrList::new();
    attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    if let Some(r) = role.clone() {
        attr.push(AttrKind::Nameval, "role", r);
    }
    attr.push(AttrKind::Nameval, "dom", dom.clone());
    attr.push(AttrKind::Nameval, "node", hex(&leaf.fields.node_id().0));
    attr.push(AttrKind::Nameval, "pub", pub_hex.clone());
    attr.push(AttrKind::Nameval, "sign", sign_hex.clone());
    if let Subject::User(uid) = leaf.fields.subject {
        attr.push(AttrKind::Nameval, "uid", uid.to_string());
    }
    attr.push(AttrKind::Nameval, "issuer", leaf.fields.reference.issuer_id.to_string());
    attr.push(AttrKind::Nameval, "kid", leaf.fields.issuer_kid.to_string());
    attr.push(AttrKind::Nameval, "serial", leaf.fields.reference.serial.to_string());
    attr.push(AttrKind::Nameval, "valid_from", leaf.fields.valid_from.to_string());
    attr.push(AttrKind::Nameval, "expires", leaf.fields.expires.to_string());
    if let Some(parent) = credential.authority() {
        attr.push(AttrKind::Nameval, "parent_issuer", parent.fields.reference.issuer_id.to_string());
        attr.push(AttrKind::Nameval, "parent_serial", parent.fields.reference.serial.to_string());
    }
    attr.push(AttrKind::Nameval, "cred", cred_hex.clone());
    let carried = pending.attr.0.iter().filter(|a| {
        !matches!(
            a.name.as_str(),
            "proto" | "role" | "pub" | "sign" | "node" | "dom" | "uid" | "issuer" | "kid"
                | "serial" | "valid_from" | "expires" | "parent_issuer" | "parent_serial"
                | "cred"
        )
    });
    for a in carried {
        if attr.find(&a.name).is_none() {
            attr.0.push(a.clone());
        }
    }
    for a in pubattr.0 {
        if a.name == "dom" {
            continue;
        }
        if attr.find(&a.name).is_none() {
            attr.0.push(a);
        }
    }
    attr.push(AttrKind::Nameval, "epoch", ca_epoch.to_string());
    let mut private = AttrList::new();
    for a in pending.privattr.0.iter() {
        if matches!(a.name.as_str(), "!priv" | "!sign") {
            private.0.push(a.clone());
        }
    }
    if private.find_val("!priv").is_none() || private.find_val("!sign").is_none() {
        return Err("install: pending mesh_id has incomplete seeds".into());
    }
    ctx.ring.del_keys(&dom_pattern(&dom));
    ctx.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
    Ok(())
}


/// ctl `seal dom=<d> vault=<path> !passphrase=<p>`: write a canonical
/// protected profile vault plus its digest-named credential companion.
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
        .find(|k| !is_pending(k) && k.attr.find("cred").is_some())
        .cloned()
        .ok_or_else(|| format!("seal: dom {dom} has no certified mesh_id"))?;
    let (_cred_bytes, credential) =
        credential_for_key(ctx, &id).map_err(|e| format!("seal: credential refused: {e}"))?;
    let leaf = credential.leaf();
    let Subject::User(uid) = leaf.fields.subject else {
        return Err("seal: protected profile requires a named user credential".into());
    };
    let Some(mut secret) = id.privattr.find_val("!priv").and_then(|v| key32(v)) else {
        return Err("seal: mesh_id has no valid !priv".into());
    };
    let derived = X25519.pubkey_from_secret(&secret);
    zeroize_bytes(&mut secret);
    if derived != leaf.fields.static_x25519_pub {
        return Err("seal: mesh_id private key does not match its credential".into());
    }
    let Some(mut sign_seed) = id.privattr.find_val("!sign").and_then(key32) else {
        return Err("seal: mesh_id has no valid !sign".into());
    };
    let derived_sign = DalekEd25519.pubkey_from_seed(&sign_seed);
    zeroize_bytes(&mut sign_seed);
    if leaf.fields.beacon_signing_pub() != Some(&derived_sign) {
        return Err("seal: mesh_id !sign does not match its credential beacon key".into());
    }
    let companion = credential.to_bytes().map_err(|e| format!("seal: {e:?}"))?;
    let digest = hex(&blake3_hash(&companion));
    let vault_path = std::path::Path::new(&path);
    let parent = vault_path.parent().ok_or("seal: vault path has no parent")?;
    let companion_path = parent.join(&digest);
    let companion_path = companion_path
        .to_str()
        .ok_or("seal: companion path is not UTF-8")?
        .to_string();
    ctx.env.write_file(&companion_path, &companion)?;
    let mut line = format!(
        "key proto=mesh_id dom={} uid={} issuer={} serial={} cred={} !priv={} !sign={}\n",
        dom,
        uid,
        leaf.fields.reference.issuer_id,
        leaf.fields.reference.serial,
        digest,
        id.privattr.find_val("!priv").unwrap_or(""),
        id.privattr.find_val("!sign").unwrap_or("")
    );
    let mut salt = [0u8; crate::vault::SALT_LEN];
    let mut nonce = [0u8; crate::vault::NONCE_LEN];
    ctx.env.fill_random(&mut salt);
    ctx.env.fill_random(&mut nonce);
    let kdf = ctx.env.vault_kdf();
    let sealed = crate::vault::seal(pass.as_bytes(), line.as_bytes(), kdf, salt, nonce);
    zeroize_string(&mut line);
    let sealed = sealed.map_err(|e| format!("seal: {e}"))?;
    ctx.env.write_file(&path, &sealed).map_err(|e| format!("seal: {e}"))
}

struct ProfileLine {
    dom: String,
    uid: Uid,
    issuer: IssuerId,
    serial: Serial,
    digest: String,
    secret: [u8; 32],
    sign: [u8; 32],
}

impl Drop for ProfileLine {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.secret);
        zeroize_bytes(&mut self.sign);
    }
}

fn parse_profile_line(text: &str) -> Result<ProfileLine, String> {
    if !text.ends_with('\n') || text.matches('\n').count() != 1 {
        return Err("vault format: protected profile must be one LF-terminated line".into());
    }
    let words: Vec<&str> = text[..text.len() - 1].split(' ').collect();
    if words.len() != 9 || words[0] != "key" || words[1] != "proto=mesh_id" {
        return Err("vault format: protected profile grammar is not canonical mesh_id".into());
    }
    let dom = words[2]
        .strip_prefix("dom=")
        .filter(|d| !d.is_empty() && d.len() <= 255 && d.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)))
        .ok_or("vault format: invalid profile domain")?;
    let uid = words[3]
        .strip_prefix("uid=")
        .and_then(|v| v.parse::<Uid>().ok())
        .ok_or("vault format: invalid profile uid")?;
    let issuer = words[4]
        .strip_prefix("issuer=")
        .and_then(|v| v.parse::<IssuerId>().ok())
        .ok_or("vault format: invalid profile issuer")?;
    let serial = words[5]
        .strip_prefix("serial=")
        .and_then(|v| v.parse::<Serial>().ok())
        .ok_or("vault format: invalid profile serial")?;
    let digest = words[6]
        .strip_prefix("cred=")
        .filter(|v| lower_hex(v, 64))
        .ok_or("vault format: invalid profile cred digest")?
        .to_string();
    let priv_hex = words[7]
        .strip_prefix("!priv=")
        .filter(|v| lower_hex(v, 64))
        .ok_or("vault format: invalid profile !priv")?;
    let mut secret = key32(priv_hex).ok_or("vault format: invalid profile !priv")?;
    if secret == [0; 32] {
        zeroize_bytes(&mut secret);
        return Err("vault format: zero profile !priv".into());
    }
    let sign_hex = words[8]
        .strip_prefix("!sign=")
        .filter(|v| lower_hex(v, 64))
        .ok_or("vault format: invalid profile !sign")?;
    let mut sign = key32(sign_hex).ok_or("vault format: invalid profile !sign")?;
    if sign == [0; 32] || sign == secret {
        zeroize_bytes(&mut secret);
        zeroize_bytes(&mut sign);
        return Err("vault format: zero or repeated profile !sign".into());
    }
    Ok(ProfileLine {
        dom: dom.to_string(),
        uid,
        issuer,
        serial,
        digest,
        secret,
        sign,
    })
}

pub(crate) struct UnlockResult {
    pub keys: usize,
    #[allow(dead_code)]
    pub uid: Option<u64>,
    #[allow(dead_code)]
    pub crl_stale: bool,
}

fn unlock_profile_line<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    path: &str,
    text: &str,
    login_user: Option<&str>,
) -> Result<UnlockResult, String> {
    let mut line = parse_profile_line(text)?;
    let parent = std::path::Path::new(path).parent().ok_or("vault format: no parent")?;
    let companion_path = parent.join(&line.digest);
    let companion_path = companion_path
        .to_str()
        .ok_or("vault format: companion path is not UTF-8")?
        .to_string();
    let bytes = ctx
        .env
        .read_file(&companion_path)
        .map_err(|e| format!("vault format: companion credential refused: {e}"))?;
    if hex(&blake3_hash(&bytes)) != line.digest {
        return Err("vault format: companion credential digest mismatch".into());
    }
    let credential = credential_from_bytes(&bytes)
        .map_err(|e| format!("vault format: companion credential refused: {e}"))?
        .1;
    let leaf = credential.leaf();
    let Subject::User(uid) = leaf.fields.subject else {
        return Err("vault: protected profile is not a user certificate".into());
    };
    if uid != line.uid
        || leaf.fields.reference.domain != Domain::from_name(&line.dom)
        || leaf.fields.reference.issuer_id != line.issuer
        || leaf.fields.reference.serial != line.serial
    {
        return Err("vault format: protected profile does not match its credential".into());
    }
    let public = X25519.pubkey_from_secret(&line.secret);
    let beacon_public = *leaf
        .fields
        .beacon_signing_pub()
        .ok_or("vault: protected profile credential has no beacon signing key")?;
    let derived_sign = DalekEd25519.pubkey_from_seed(&line.sign);
    if derived_sign != beacon_public {
        return Err("vault format: protected profile !sign does not match its credential".into());
    }
    let (pin, ca_epoch, view, state) =
        crlview::load_for(ctx, &line.dom).map_err(|e| format!("vault: {e}"))?;
    let now = ctx.env.now_unix();
    let fresh = state.fresh(now).map_err(|e| format!("vault: CRL refused: {e:?}"))?;
    let epoch = view.epoch(ca_epoch);
    let verified = credential
        .verify(&pin, &public, epoch, &fresh)
        .map_err(|e| format!("vault: mesh_id cert refused: {e:?}"))?;
    let user_name = if let Some(user) = login_user {
        let Some(key) = find_key(ctx, ProtoKind::MeshUsers, &line.dom, "") else {
            return Err(format!("vault: no mesh_users key for dom {}", line.dom));
        };
        let Some(users_path) = key.attr.find_val("path").map(str::to_string) else {
            return Err("vault: mesh_users has no path".into());
        };
        let sig_path = key.attr.find_val("sig").map_or_else(|| format!("{users_path}.sig"), str::to_string);
        let floor = match key.attr.find_val("seq") {
            Some(v) => v.parse::<u64>().map_err(|_| format!("vault: mesh_users seq={v} is not a u64"))?,
            None => 0,
        };
        let body = ctx.env.read_file(&users_path).map_err(|e| format!("vault: users read failed: {e}"))?;
        let sig = ctx.env.read_file(&sig_path).map_err(|e| format!("vault: users read failed: {e}"))?;
        let dir = VerifiedDirectory::verify(&sig, &body, &pin, floor)
            .map_err(|e| format!("vault: users directory refused: {e:?}"))?;
        ctx.ring.set_attr(key.id, "seq", &dir.sequence().to_string());
        match dir.user_name(uid) {
            None => {
                return Err(format!(
                    "unlock: {}: uid {uid} has no directory entry",
                    r9_cmdlib::quote(user)
                ))
            }
            Some(name) if name != user => {
                return Err(format!(
                    "unlock: {}: uid {uid} is another name in the directory",
                    r9_cmdlib::quote(user)
                ))
            }
            Some(name) => name.to_string(),
        }
    } else {
        String::new()
    };
    let _ = verified;
    let leaf = leaf.fields;
    let parent_ref = credential.authority().map(|p| p.fields.reference);
    let mut attr = AttrList::new();
    attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
    attr.push(AttrKind::Nameval, "role", "client");
    if !user_name.is_empty() {
        attr.push(AttrKind::Nameval, "user", user_name);
    }
    attr.push(AttrKind::Nameval, "dom", line.dom.clone());
    attr.push(AttrKind::Nameval, "node", hex(&leaf.node_id().0));
    attr.push(AttrKind::Nameval, "pub", hex(&leaf.static_x25519_pub));
    attr.push(AttrKind::Nameval, "sign", hex(&beacon_public));
    attr.push(AttrKind::Nameval, "uid", line.uid.to_string());
    attr.push(AttrKind::Nameval, "issuer", leaf.reference.issuer_id.to_string());
    attr.push(AttrKind::Nameval, "kid", leaf.issuer_kid.to_string());
    attr.push(AttrKind::Nameval, "serial", leaf.reference.serial.to_string());
    attr.push(AttrKind::Nameval, "valid_from", leaf.valid_from.to_string());
    attr.push(AttrKind::Nameval, "expires", leaf.expires.to_string());
    if let Some(parent_ref) = parent_ref {
        attr.push(AttrKind::Nameval, "parent_issuer", parent_ref.issuer_id.to_string());
        attr.push(AttrKind::Nameval, "parent_serial", parent_ref.serial.to_string());
    }
    attr.push(AttrKind::Nameval, "cred", line.digest.clone());
    attr.push(AttrKind::Nameval, "path", companion_path.clone());
    let mut private = AttrList::new();
    let priv_hex = hex(&line.secret);
    let sign_hex = hex(&line.sign);
    private.push(AttrKind::Nameval, "!priv", priv_hex);
    private.push(AttrKind::Nameval, "!sign", sign_hex);
    zeroize_bytes(&mut line.secret);
    zeroize_bytes(&mut line.sign);
    let mut pat = dom_pattern(&line.dom);
    pat.push(AttrKind::Nameval, "role", "client");
    ctx.ring.del_keys(&pat);
    ctx.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
    Ok(UnlockResult { keys: 1, uid: Some(line.uid.get()), crl_stale: false })
}

/// Unlock a canonical protected profile vault, or a Wi-Fi/public-key vault
/// (never a legacy mesh identity payload).
pub(crate) fn unlock_profile<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    path: &str,
    passphrase: &[u8],
    login_user: Option<&str>,
) -> Result<UnlockResult, String> {
    let raw = ctx.env.read_file(path)?;
    let _ = crate::vault::vault_params(&raw).map_err(|e| e.to_string())?;
    let plain = crate::vault::open(passphrase, &raw).map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(plain.bytes())
        .map_err(|_| "vault format: plaintext is not UTF-8".to_string())?;
    if text.contains("proto=mesh_id_v2") {
        return Err("vault format: legacy mesh_id_v2 protected payload refused".into());
    }
    if text.contains("proto=mesh_id") {
        if !text.contains(" cred=") || text.contains(" cert=") || text.contains("subca=") {
            return Err("vault format: legacy mesh_id protected payload refused".into());
        }
        return unlock_profile_line(ctx, path, text, login_user);
    }
    if !text.is_empty() {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            if !line.starts_with("key ") {
                return Err("vault format: holds only key lines".into());
            }
            let attr = AttrList::parse(&line[4..]);
            let proto = attr.find_val("proto").and_then(ProtoKind::from_name);
            if !proto.is_some_and(|p| p == ProtoKind::Pass || p.is_mesh_key()) {
                return Err("vault format: holds only mesh or wifi keys".into());
            }
        }
    }
    let report = crate::vault::unlock(ctx, path, passphrase, login_user)?;
    Ok(UnlockResult { keys: report.keys, uid: report.uid.map(u64::from), crl_stale: report.crl_stale })
}

/// Validate canonical ctl key grammar before it enters the ring.
pub(crate) fn validate_key_line(
    proto: ProtoKind,
    attr: &AttrList,
    _privattr: &AttrList,
) -> Result<(), String> {
    match proto {
        ProtoKind::MeshCa => {
            let dom = attr.find_val("dom").ok_or("mesh_ca: dom not specified")?;
            root_pin_from_attrs(attr, dom).map(|_| ())
        }
        ProtoKind::MeshCrl => {
            let _dom = attr.find_val("dom").ok_or("mesh_crl: dom not specified")?;
            if attr.find_val("serials").is_some()
                || attr.find_val("uids").is_some()
                || attr.find_val("floor").is_some()
            {
                return Err("legacy inline mesh_crl list refused; signed path= required".into());
            }
            let Some(path) = attr.find_val("path") else {
                return Err("mesh_crl has no path=".into());
            };
            if path.is_empty() {
                return Err("mesh_crl has empty path=".into());
            }
            Ok(())
        }
        ProtoKind::MeshUsers => {
            let _dom = attr.find_val("dom").ok_or("mesh_users: dom not specified")?;
            if attr.find_val("path").is_none_or(str::is_empty) {
                return Err("mesh_users has no path=".into());
            }
            Ok(())
        }
        ProtoKind::MeshId => {
            if attr.find("cred").is_none() && attr.find("cert").is_none() {
                return Err("mesh_id requires a canonical credential (cred=)".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Sign the canonical 148-byte `r9 mesh beacon key pop\0` proof for a pending
/// or certified `mesh_id` key. The public fields must match the key exactly.
pub fn sign_beacon_key_pop(key: &Key, pop: &BeaconKeyPop) -> Result<[u8; 64], String> {
    if key.proto != ProtoKind::MeshId {
        return Err("beacon key pop: not a mesh_id key".into());
    }
    pop.encode_tbs().map_err(|e| format!("beacon key pop: {e}"))?;
    if key.attr.find_val("pub").and_then(key32) != Some(pop.static_x25519_pub) {
        return Err("beacon key pop: static key does not match mesh_id pub=".into());
    }
    if key.attr.find_val("sign").and_then(key32) != Some(pop.beacon_ed25519_pub) {
        return Err("beacon key pop: beacon key does not match mesh_id sign=".into());
    }
    let Some(mut seed) = key.privattr.find_val("!sign").and_then(key32) else {
        return Err("beacon key pop: mesh_id has no !sign seed".into());
    };
    let derived = DalekEd25519.pubkey_from_seed(&seed);
    if derived != pop.beacon_ed25519_pub {
        zeroize_bytes(&mut seed);
        return Err("beacon key pop: !sign does not match the beacon key".into());
    }
    let result = pop.sign(&seed).map_err(|e| format!("beacon key pop: {e}"));
    zeroize_bytes(&mut seed);
    result
}

/// Single-use challenge tracking for the enrollment key PoP, keyed by the
/// enrollment session's domain/issuer/node and challenge nonce.
#[derive(Default)]
pub struct BeaconKeyPopReplay {
    seen: std::collections::BTreeSet<([u8; 16], [u8; 16], u16, [u8; 16], [u8; 32])>,
}

impl BeaconKeyPopReplay {
    /// Verify expected session fields, strict signature, and challenge freshness.
    pub fn verify(
        &mut self,
        pop: &BeaconKeyPop,
        signature: &[u8; 64],
        expected_domain: Domain,
        expected_issuer_id: IssuerId,
        expected_issuer_kid: KeyId,
        expected_challenge: &[u8; 32],
    ) -> Result<(), String> {
        if pop.domain != expected_domain.0
            || pop.issuer_id != *expected_issuer_id.as_bytes()
            || pop.issuer_kid != expected_issuer_kid.get()
            || pop.challenge_nonce != *expected_challenge
        {
            return Err("beacon key pop fields do not match the enrollment session".into());
        }
        let key = (
            pop.domain,
            pop.issuer_id,
            pop.issuer_kid,
            pop.node_id,
            pop.challenge_nonce,
        );
        if self.seen.contains(&key) {
            return Err("beacon key pop challenge was already used".into());
        }
        if !pop.verify(signature) {
            return Err("beacon key pop signature refused".into());
        }
        self.seen.insert(key);
        Ok(())
    }
}

#[cfg(test)]
#[path = "meshkey_tests.rs"]
mod tests;
