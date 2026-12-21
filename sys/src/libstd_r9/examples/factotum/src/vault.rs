//! The local key vault: factotum `key` lines (a `mesh_id` `!priv` + `cert`,
//! optionally its `mesh_ca`/`mesh_crl`/`mesh_users`) sealed under a
//! passphrase (LOGIN-MESH-DESIGN §5a, §8).
//!
//! Layout (integers little-endian):
//!
//! ```text
//! magic "R9VAULT\n"  version 1  kdf 1 (Argon2id v0x13)
//! m_kib u32  t u32  p u32  salt[16]  nonce[12]  ct_len u32  ct  tag[32]
//! ```
//!
//! Argon2id turns the passphrase and salt into a 32-byte root.  HKDF-SHA256
//! splits the root into a ChaCha20 key and a keyed-BLAKE3 key.  The tag
//! covers every byte before it (encrypt-then-MAC), so the KDF parameters
//! are authenticated too.  Only factotum opens a vault; the plaintext never
//! leaves it.

use argon2::{Algorithm, Argon2, Params, Version};
use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_keyed, verify_keyed};
use crypto::page::chacha20_xor;

use crypto::cert::{CertFlags, MeshCert};
use crypto::noise_ik::{Dh25519, X25519};
use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::env::Env;
use crate::keyring::{zeroize_bytes, zeroize_string};
use crate::proto::ProtoKind;
use crate::proto::noise_ik::{
    find_key, hex32, is_user_cert, key_chain, load_users, unhex, verify_cert,
};
use crate::rpc::{CoreCtx, ctl_write};
use crypto::userdir::interactive_name;

pub mod v2;

/// The vault magic.
pub const MAGIC: &[u8; 8] = b"R9VAULT\n";
/// The vault format version.
pub const VERSION: u8 = 1;
/// The KDF id for Argon2id version 0x13.
pub const KDF_ARGON2ID: u8 = 1;
/// The salt length.
pub const SALT_LEN: usize = 16;
/// The ChaCha20 nonce length.
pub const NONCE_LEN: usize = 12;
/// The keyed-BLAKE3 tag length.
pub const TAG_LEN: usize = 32;
/// The largest plaintext accepted.
pub const MAX_PLAINTEXT: usize = 64 * 1024;
/// The fixed header length before the ciphertext.
pub const HEADER_LEN: usize = 8 + 1 + 1 + 12 + SALT_LEN + NONCE_LEN + 4;

/// Argon2id cost parameters.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_kib: u32,
    /// Passes.
    pub t: u32,
    /// Lanes.
    pub p: u32,
}

/// The parameters new vaults use (owner decision Q2; one point of change):
/// RustCrypto/OWASP's Argon2id baseline, 19 MiB, 2 passes, 1 lane.
pub const DEFAULT_KDF: KdfParams = KdfParams { m_kib: 19 * 1024, t: 2, p: 1 };

/// The costliest parameters `open` will run before the tag is checked, so a
/// planted vault cannot make factotum allocate without bound.
pub const MAX_KDF: KdfParams = KdfParams { m_kib: 256 * 1024, t: 16, p: 8 };

/// A vault refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VaultError {
    /// Not a vault, or a structural error.
    Format(String),
    /// The passphrase is wrong or the vault was altered.
    Authentication,
    /// The KDF refused its parameters.
    Kdf(String),
}

impl core::fmt::Display for VaultError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Format(why) => write!(f, "vault format: {why}"),
            Self::Authentication => f.write_str("vault: wrong passphrase or altered vault"),
            Self::Kdf(why) => write!(f, "vault kdf: {why}"),
        }
    }
}

/// Plaintext that is zeroed when dropped.
pub struct Plaintext(Vec<u8>);

impl Plaintext {
    /// The bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Plaintext {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

struct VaultKeys {
    enc: [u8; 32],
    mac: [u8; 32],
}

impl Drop for VaultKeys {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.enc);
        zeroize_bytes(&mut self.mac);
    }
}

fn derive(
    passphrase: &[u8],
    salt: &[u8; SALT_LEN],
    kdf: KdfParams,
) -> Result<VaultKeys, VaultError> {
    let params = Params::new(kdf.m_kib, kdf.t, kdf.p, Some(32))
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    let mut root = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase, salt, &mut root)
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    let mut prk = hkdf_extract(b"r9-vault-v1", &root);
    zeroize_bytes(&mut root);
    let mut keys = VaultKeys { enc: [0; 32], mac: [0; 32] };
    let ok = hkdf_expand(&prk, b"r9-vault-v1:encryption", &mut keys.enc).is_ok()
        && hkdf_expand(&prk, b"r9-vault-v1:authentication", &mut keys.mac).is_ok();
    zeroize_bytes(&mut prk);
    if !ok {
        return Err(VaultError::Kdf("hkdf expand".to_string()));
    }
    Ok(keys)
}

fn header(kdf: KdfParams, salt: &[u8; SALT_LEN], nonce: &[u8; NONCE_LEN], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(KDF_ARGON2ID);
    out.extend_from_slice(&kdf.m_kib.to_le_bytes());
    out.extend_from_slice(&kdf.t.to_le_bytes());
    out.extend_from_slice(&kdf.p.to_le_bytes());
    out.extend_from_slice(salt);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out
}

/// Seal `plaintext` under `passphrase` with caller-supplied random salt and
/// nonce (factotum draws them from `#c/urandom`).
pub fn seal(
    passphrase: &[u8],
    plaintext: &[u8],
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
) -> Result<Vec<u8>, VaultError> {
    if plaintext.len() > MAX_PLAINTEXT {
        return Err(VaultError::Format("plaintext too large".to_string()));
    }
    let keys = derive(passphrase, &salt, kdf)?;
    let mut out = header(kdf, &salt, &nonce, plaintext.len());
    let start = out.len();
    out.extend_from_slice(plaintext);
    chacha20_xor(&keys.enc, &nonce, 0, &mut out[start..])
        .map_err(|e| VaultError::Format(format!("{e:?}")))?;
    let tag = blake3_keyed(&keys.mac, &out);
    out.extend_from_slice(&tag);
    Ok(out)
}

fn u32_at(raw: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]])
}

/// The KDF parameters a vault names, checked against [`MAX_KDF`].
pub fn vault_params(raw: &[u8]) -> Result<KdfParams, VaultError> {
    let format = |why: &str| VaultError::Format(why.to_string());
    if raw.len() < HEADER_LEN + TAG_LEN {
        return Err(format("short vault"));
    }
    if &raw[..8] != MAGIC {
        return Err(format("bad magic"));
    }
    if raw[8] != VERSION {
        return Err(VaultError::Format(format!("unknown version {}", raw[8])));
    }
    if raw[9] != KDF_ARGON2ID {
        return Err(VaultError::Format(format!("unknown kdf {}", raw[9])));
    }
    let kdf = KdfParams { m_kib: u32_at(raw, 10), t: u32_at(raw, 14), p: u32_at(raw, 18) };
    if kdf.m_kib > MAX_KDF.m_kib || kdf.t > MAX_KDF.t || kdf.p > MAX_KDF.p {
        return Err(format("kdf parameters exceed the open limit"));
    }
    if raw.len() != HEADER_LEN + u32_at(raw, HEADER_LEN - 4) as usize + TAG_LEN {
        return Err(format("ciphertext length mismatch"));
    }
    Ok(kdf)
}

/// Open a vault, checking the tag before decrypting.
pub fn open(passphrase: &[u8], raw: &[u8]) -> Result<Plaintext, VaultError> {
    let kdf = vault_params(raw)?;
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[22..22 + SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&raw[22 + SALT_LEN..22 + SALT_LEN + NONCE_LEN]);
    let keys = derive(passphrase, &salt, kdf)?;
    let body = raw.len() - TAG_LEN;
    if verify_keyed(&keys.mac, &raw[..body], &raw[body..]).is_err() {
        return Err(VaultError::Authentication);
    }
    let mut plain = Plaintext(raw[HEADER_LEN..body].to_vec());
    chacha20_xor(&keys.enc, &nonce, 0, &mut plain.0)
        .map_err(|e| VaultError::Format(format!("{e:?}")))?;
    Ok(plain)
}

/// One checked `mesh_id` line.
struct CheckedId {
    cert: MeshCert,
    dom: String,
    ca_pub: [u8; 32],
    kid: Option<u16>,
    crl_stale: bool,
}

fn check_mesh_id<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    key: &AttrList,
    vault_ca: &[AttrList],
    tolerate_stale_crl: bool,
) -> Result<CheckedId, String> {
    let dom = key.find_val("dom").ok_or("vault: mesh_id without dom")?;
    let mut seed = hex32(key.find_val("!priv")).ok_or("vault: mesh_id without a valid !priv")?;
    let public = X25519.pubkey_from_secret(&seed);
    zeroize_bytes(&mut seed);
    let cert = key
        .find_val("cert")
        .and_then(unhex)
        .and_then(|b| MeshCert::from_bytes(&b).ok())
        .ok_or("vault: mesh_id without a valid cert (identity must be CA-certified)")?;
    if cert.static_x25519_pub != public {
        return Err("vault: mesh_id cert does not bind its !priv".to_string());
    }
    let field = |a: &AttrList, n: &str| a.find_val(n).map(str::to_string);
    let ca = vault_ca
        .iter()
        .find(|a| a.find_val("dom") == Some(dom))
        .map(|a| (field(a, "pub"), field(a, "epoch"), field(a, "kid")))
        .or_else(|| {
            find_key(ctx, ProtoKind::MeshCa, dom, "")
                .map(|k| (field(&k.attr, "pub"), field(&k.attr, "epoch"), field(&k.attr, "kid")))
        })
        .ok_or_else(|| format!("vault: no mesh_ca for dom {}", quote(dom)))?;
    let ca_pub = hex32(ca.0.as_deref()).ok_or("vault: mesh_ca has no valid pub")?;
    let epoch = ca.1.and_then(|e| e.parse::<u16>().ok()).unwrap_or(0);
    let kid = ca.2.and_then(|k| k.parse::<u16>().ok());
    // Owner Q5: a CRL that cannot be read, or is not fresh, still allows a
    // local console login; noise_ik refuses mesh dials and serving until it
    // is refreshed.  The revocations a stale view holds still apply, and
    // the certificate must be valid at the epoch the CRL published.
    let (view, crl_stale) = match crate::crlview::load(ctx, dom, &ca_pub) {
        Ok(view) => {
            let stale = view.require_fresh().is_err();
            (view, stale)
        }
        Err(_) if tolerate_stale_crl => (Default::default(), true),
        Err(e) => return Err(e),
    };
    let chain = key_chain(key).map_err(|e| format!("vault: mesh_id {e}"))?;
    let epoch = view.epoch(epoch);
    verify_cert(&cert, &chain, &view.crl, dom, kid, &ca_pub, CertFlags::NODE, epoch, Some(&public))
        .map_err(|e| format!("vault: mesh_id cert refused: {e}"))?;
    Ok(CheckedId { cert, dom: dom.to_string(), ca_pub, kid, crl_stale })
}

/// An unlocked vault's re-sealing state.  The passphrase copy is zeroed on
/// drop; nothing here is ever written in plaintext outside the sealed vault.
pub struct VaultSession {
    path: String,
    passphrase: Vec<u8>,
    kdf: KdfParams,
    /// The non-Wi-Fi (mesh) key lines from the opened vault, preserved verbatim.
    mesh_lines: Vec<String>,
}

impl Drop for VaultSession {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.passphrase);
        for line in &mut self.mesh_lines {
            zeroize_string(line);
        }
    }
}

/// Re-seal the currently unlocked vault with the live Wi-Fi key set (plus the
/// mesh lines it was opened with).
pub fn rewrite_unlocked<E: Env>(ctx: &mut CoreCtx<'_, E>) -> Result<(), String> {
    let Some(session) = ctx.vault.as_mut() else {
        return Ok(());
    };
    let mut text = String::new();
    for line in &session.mesh_lines {
        text.push_str(line);
        text.push('\n');
    }
    for key in ctx.ring.keys() {
        if crate::wifi::is_wifi_key(key) {
            text.push_str(&crate::wifi::key_line(key));
        }
    }
    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    ctx.env.fill_random(&mut salt);
    ctx.env.fill_random(&mut nonce);
    let kdf = session.kdf;
    let path = session.path.clone();
    let sealed = seal(&session.passphrase, text.as_bytes(), kdf, salt, nonce);
    zeroize_string(&mut text);
    let sealed = sealed.map_err(|e| format!("vault: {e}"))?;
    ctx.env.write_file(&path, &sealed).map_err(|e| format!("vault: {e}"))
}

/// What [`unlock`] loaded.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UnlockReport {
    /// Keys loaded.
    pub keys: usize,
    /// The login principal's uid (login mode only).
    pub uid: Option<u32>,
    /// The CRL could not be read; the login was allowed (owner Q5).
    pub crl_stale: bool,
}

/// The login-mode refusals' stable prefixes (`factotum::login` maps them).
pub const E_NOT_USER: &str = "not a user certificate";
/// See [`E_NOT_USER`].
pub const E_NO_ENTRY: &str = "has no directory entry";
/// See [`E_NOT_USER`].
pub const E_OTHER_NAME: &str = "is another name in the directory";

fn check_login<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    user: &str,
    ids: &[CheckedId],
) -> Result<u32, String> {
    let Some(id) = ids.iter().find(|id| is_user_cert(&id.cert)) else {
        return Err(format!("unlock: {}: {E_NOT_USER}", quote(user)));
    };
    let uid = id.cert.principal_uid();
    let dir = load_users(ctx, &id.dom, id.kid, &id.ca_pub).map_err(|e| format!("unlock: {e}"))?;
    match interactive_name(dir.as_ref(), uid) {
        None => Err(format!("unlock: {}: uid {uid} {E_NO_ENTRY}", quote(user))),
        Some(name) if name != user => {
            Err(format!("unlock: {}: uid {uid} {E_OTHER_NAME}", quote(user)))
        }
        Some(_) => Ok(uid),
    }
}

/// The ctl `unlock vault=<path> [user=<name>] !passphrase=<p>` verb and
/// `factotum -v`: open the vault, check every line is a mesh `key` line and
/// every `mesh_id` is a CA-certified key that its `!priv` matches (against
/// the vault's or the ring's `mesh_ca`, and the CRL), then load the lines.
///
/// With `login_user` (interactive login) it also requires a user
/// certificate whose directory entry is exactly that name (owner Q1), lets
/// an unreadable CRL through as `crl_stale` (owner Q5), and tags the loaded
/// `mesh_id` with `user=<name>` (and `crl=stale`).  Nothing loads unless
/// every check passes.
pub fn unlock<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    path: &str,
    passphrase: &[u8],
    login_user: Option<&str>,
) -> Result<UnlockReport, String> {
    let raw = ctx.env.read_file(path)?;
    let kdf = vault_params(&raw).map_err(|e| e.to_string())?;
    let plain = open(passphrase, &raw).map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(plain.bytes()).map_err(|_| "vault: plaintext is not text")?;
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut parsed = Vec::with_capacity(lines.len());
    let mut wifi_flags = Vec::with_capacity(lines.len());
    for line in &lines {
        let rest = line.strip_prefix("key ").ok_or("vault: holds only key lines")?;
        let attr = AttrList::parse(rest);
        let proto = attr.find_val("proto").and_then(ProtoKind::from_name);
        if proto == Some(ProtoKind::Pass) && crate::wifi::looks_wifi_key(&attr) {
            crate::wifi::validate_attrs(&attr).map_err(|e| format!("vault: {e}"))?;
            parsed.push((proto, attr));
            wifi_flags.push(true);
            continue;
        }
        if !proto.is_some_and(ProtoKind::is_mesh_key) {
            return Err("vault: holds only mesh keys".to_string());
        }
        parsed.push((proto, attr));
        wifi_flags.push(false);
    }
    let cas: Vec<AttrList> = parsed
        .iter()
        .filter(|(p, _)| *p == Some(ProtoKind::MeshCa))
        .map(|(_, a)| a.clone())
        .collect();
    let mut ids = Vec::new();
    let mut result = Ok(());
    for (proto, attr) in &parsed {
        if *proto == Some(ProtoKind::MeshId) && result.is_ok() {
            match check_mesh_id(ctx, attr, &cas, login_user.is_some()) {
                Ok(id) => ids.push(id),
                Err(e) => result = Err(e),
            }
        }
    }
    for (_, attr) in &mut parsed {
        for a in attr.0.iter_mut() {
            zeroize_string(&mut a.val);
        }
    }
    result?;
    let uid = match login_user {
        Some(user) => Some(check_login(ctx, user, &ids)?),
        None => None,
    };
    // A login tags every mesh key it loads with its user and uid, so the
    // session supervisor's `delkey user=<name>` (or `delkey uid=<n>`) drops
    // them; Wi-Fi keys stay untagged so session cleanup never removes them.
    let tag = match (login_user, uid) {
        (Some(user), Some(uid)) => format!(" user={} uid={uid}", quote(user)),
        _ => String::new(),
    };
    let previous = ctx.vault.take();
    let mut load_error = None;
    for (i, line) in lines.iter().enumerate() {
        let mut tagged = if wifi_flags[i] { (*line).to_string() } else { format!("{line}{tag}") };
        let loaded = ctl_write(ctx, &tagged, false);
        zeroize_string(&mut tagged);
        if let Err(e) = loaded {
            load_error = Some(e);
            break;
        }
    }
    if let Some(e) = load_error {
        *ctx.vault = previous;
        return Err(e);
    }
    let mesh_lines = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !wifi_flags[*i])
        .map(|(_, line)| (*line).to_string())
        .collect();
    *ctx.vault = Some(VaultSession {
        path: path.to_string(),
        passphrase: passphrase.to_vec(),
        kdf,
        mesh_lines,
    });
    let crl_stale = ids.iter().any(|id| id.crl_stale);
    if let Some(user) = login_user {
        for id in ids.iter().filter(|id| is_user_cert(&id.cert)) {
            let cert_hex: String = id.cert.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
            let found: Vec<_> = ctx
                .ring
                .keys()
                .iter()
                .filter(|k| {
                    k.proto == ProtoKind::MeshId && k.attr.find_val("cert") == Some(&cert_hex)
                })
                .map(|k| k.id)
                .collect();
            for kid in found {
                ctx.ring.set_attr(kid, "user", user);
                if id.crl_stale {
                    ctx.ring.set_attr(kid, "crl", "stale");
                }
            }
        }
    }
    Ok(UnlockReport { keys: lines.len(), uid, crl_stale })
}

#[cfg(test)]
pub(crate) const TEST_KDF: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"key proto=mesh_id dom=d role=client !priv=00 cert=00\n";

    fn sealed() -> Vec<u8> {
        seal(b"correct horse", SECRET, TEST_KDF, [7; SALT_LEN], [9; NONCE_LEN]).unwrap()
    }

    #[test]
    fn vault_round_trip() {
        let raw = sealed();
        assert!(!raw.windows(8).any(|w| w == b"!priv=00"), "the plaintext is not in the file");
        assert_eq!(open(b"correct horse", &raw).unwrap().bytes(), SECRET);
        assert_eq!(vault_params(&raw).unwrap(), TEST_KDF);
    }

    #[test]
    fn a_wrong_passphrase_is_refused() {
        assert_eq!(open(b"wrong horse", &sealed()).err(), Some(VaultError::Authentication));
    }

    #[test]
    fn tampering_anywhere_is_refused() {
        let raw = sealed();
        for at in [HEADER_LEN, raw.len() - 1, 22, 26] {
            let mut bad = raw.clone();
            bad[at] ^= 1;
            assert_eq!(
                open(b"correct horse", &bad).err(),
                Some(VaultError::Authentication),
                "{at}"
            );
        }
        let mut weaker = raw.clone();
        weaker[14] = 2;
        assert_eq!(open(b"correct horse", &weaker).err(), Some(VaultError::Authentication));
        let mut huge = raw.clone();
        huge[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(open(b"correct horse", &huge), Err(VaultError::Format(_))));
        assert!(matches!(open(b"correct horse", &raw[..40]), Err(VaultError::Format(_))));
        let mut magic = raw.clone();
        magic[0] = b'X';
        assert!(matches!(open(b"correct horse", &magic), Err(VaultError::Format(_))));
    }

    #[test]
    fn the_default_kdf_is_argon2id_baseline() {
        assert_eq!(DEFAULT_KDF, KdfParams { m_kib: 19456, t: 2, p: 1 });
        assert!(Params::new(DEFAULT_KDF.m_kib, DEFAULT_KDF.t, DEFAULT_KDF.p, Some(32)).is_ok());
    }
}
