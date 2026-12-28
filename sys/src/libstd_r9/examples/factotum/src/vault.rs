//! The local key vault: factotum `key` lines (a `mesh_id` `!priv` + `cert`,
//! optionally its `mesh_ca`/`mesh_crl`/`mesh_users`) sealed under a
//! passphrase (LOGIN-MESH-DESIGN §5a, §8).
//!
//! Layout (integers little-endian):
//!
//! ```text
//! magic "R9VAULT\0"  kdf 1 (Argon2id v0x13)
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

use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::env::Env;
use crate::keyring::{zeroize_bytes, zeroize_string};
use crate::proto::ProtoKind;
use crate::rpc::{CoreCtx, ctl_write};

pub mod identity;

/// The vault magic.
pub const MAGIC: &[u8; 8] = b"R9VAULT\0";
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
pub const HEADER_LEN: usize = 8 + 1 + 12 + SALT_LEN + NONCE_LEN + 4;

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
    let mut prk = hkdf_extract(b"r9 vault\0", &root);
    zeroize_bytes(&mut root);
    let mut keys = VaultKeys { enc: [0; 32], mac: [0; 32] };
    let ok = hkdf_expand(&prk, b"r9 vault encryption\0", &mut keys.enc).is_ok()
        && hkdf_expand(&prk, b"r9 vault authentication\0", &mut keys.mac).is_ok();
    zeroize_bytes(&mut prk);
    if !ok {
        return Err(VaultError::Kdf("hkdf expand".to_string()));
    }
    Ok(keys)
}

fn header(kdf: KdfParams, salt: &[u8; SALT_LEN], nonce: &[u8; NONCE_LEN], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(MAGIC);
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
    if let Err(e) = chacha20_xor(&keys.enc, &nonce, 0, &mut out[start..]) {
        zeroize_bytes(&mut out);
        return Err(VaultError::Format(format!("{e:?}")));
    }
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
    if raw[8] != KDF_ARGON2ID {
        return Err(VaultError::Format(format!("unknown kdf {}", raw[8])));
    }
    let kdf = KdfParams { m_kib: u32_at(raw, 9), t: u32_at(raw, 13), p: u32_at(raw, 17) };
    if kdf.m_kib > MAX_KDF.m_kib || kdf.t > MAX_KDF.t || kdf.p > MAX_KDF.p {
        return Err(format("kdf parameters exceed the open limit"));
    }
    let ct_len = u64::from(u32_at(raw, HEADER_LEN - 4));
    let expected = (HEADER_LEN as u64)
        .checked_add(ct_len)
        .and_then(|n| n.checked_add(TAG_LEN as u64))
        .ok_or_else(|| format("ciphertext length overflow"))?;
    if ct_len > MAX_PLAINTEXT as u64 || raw.len() as u64 != expected {
        return Err(format("ciphertext length mismatch"));
    }
    Ok(kdf)
}

/// Open a vault, checking the tag before decrypting.
pub fn open(passphrase: &[u8], raw: &[u8]) -> Result<Plaintext, VaultError> {
    let kdf = vault_params(raw)?;
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[21..21 + SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&raw[21 + SALT_LEN..21 + SALT_LEN + NONCE_LEN]);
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
    /// The login principal's uid (canonical profiles use `meshkey`).
    pub uid: Option<u32>,
    /// The CRL could not be read; canonical profiles fail closed.
    pub crl_stale: bool,
}

/// Open a Wi-Fi/public-key vault and remember its non-Wi-Fi lines for
/// re-sealing. Canonical protected profiles (`proto=mesh_id`) are handled
/// exclusively by [`crate::vault::identity::LoginVault`] through
/// `meshkey::unlock_profile`; this loader refuses legacy mesh identity
/// payloads instead of accepting old certificate grammars.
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
        if proto == Some(ProtoKind::MeshId) {
            return Err("vault: protected profile requires the canonical unlock path".to_string());
        }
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
    for (_, attr) in &mut parsed {
        for a in attr.0.iter_mut() {
            zeroize_string(&mut a.val);
        }
    }
    if let Some(user) = login_user {
        return Err(format!("unlock: {}: not a user certificate", quote(user)));
    }
    let previous = ctx.vault.take();
    let mut load_error = None;
    for line in &lines {
        if let Err(e) = ctl_write(ctx, line, false) {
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
    Ok(UnlockReport { keys: lines.len(), uid: None, crl_stale: false })
}

#[cfg(test)]
pub(crate) const TEST_KDF: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"key proto=mesh_id dom=d uid=1 issuer=11111111111111111111111111111111 serial=1 cred=0000000000000000000000000000000000000000000000000000000000000000 !priv=0000000000000000000000000000000000000000000000000000000000000000\n";

    fn sealed() -> Vec<u8> {
        seal(b"correct horse", SECRET, TEST_KDF, [7; SALT_LEN], [9; NONCE_LEN]).unwrap()
    }

    fn old_keys(passphrase: &[u8]) -> VaultKeys {
        let params = Params::new(TEST_KDF.m_kib, TEST_KDF.t, TEST_KDF.p, Some(32)).unwrap();
        let mut root = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(passphrase, &[7; SALT_LEN], &mut root)
            .unwrap();
        let prk = hkdf_extract(b"r9-vault-v1", &root);
        zeroize_bytes(&mut root);
        let mut keys = VaultKeys { enc: [0; 32], mac: [0; 32] };
        hkdf_expand(&prk, b"r9-vault-v1:encryption", &mut keys.enc).unwrap();
        hkdf_expand(&prk, b"r9-vault-v1:authentication", &mut keys.mac).unwrap();
        keys
    }

    fn seal_with_keys(keys: &VaultKeys, header: &[u8]) -> Vec<u8> {
        let mut out = header.to_vec();
        let start = out.len();
        out.extend_from_slice(SECRET);
        chacha20_xor(&keys.enc, &[9; NONCE_LEN], 0, &mut out[start..]).unwrap();
        let tag = blake3_keyed(&keys.mac, &out);
        out.extend_from_slice(&tag);
        out
    }

    #[test]
    fn vault_round_trip() {
        let raw = sealed();
        assert_eq!(HEADER_LEN, 53);
        assert_eq!(raw.len(), HEADER_LEN + SECRET.len() + TAG_LEN);
        assert_eq!(&raw[..8], b"R9VAULT\0");
        assert_eq!(raw[8], KDF_ARGON2ID);
        assert_eq!(u32_at(&raw, 9), TEST_KDF.m_kib);
        assert_eq!(u32_at(&raw, 13), TEST_KDF.t);
        assert_eq!(u32_at(&raw, 17), TEST_KDF.p);
        assert_eq!(&raw[21..37], &[7; SALT_LEN]);
        assert_eq!(&raw[37..49], &[9; NONCE_LEN]);
        assert_eq!(u32_at(&raw, 49) as usize, SECRET.len());
        assert!(!raw.windows(6).any(|w| w == b"!priv"), "the plaintext is not in the file");
        assert_eq!(open(b"correct horse", &raw).unwrap().bytes(), SECRET);
        assert_eq!(vault_params(&raw).unwrap(), TEST_KDF);
    }

    #[test]
    fn a_wrong_passphrase_is_refused() {
        assert_eq!(open(b"wrong horse", &sealed()).err(), Some(VaultError::Authentication));
    }

    #[test]
    fn plaintext_bounds_and_maximum_sealed_size_are_enforced() {
        let too_large = vec![0u8; MAX_PLAINTEXT + 1];
        assert!(matches!(
            seal(b"correct horse", &too_large, TEST_KDF, [7; SALT_LEN], [9; NONCE_LEN]),
            Err(VaultError::Format(_))
        ));
        let largest = vec![0x5a; MAX_PLAINTEXT];
        let raw =
            seal(b"correct horse", &largest, TEST_KDF, [7; SALT_LEN], [9; NONCE_LEN]).unwrap();
        assert_eq!(raw.len(), 65_621);
        assert_eq!(open(b"correct horse", &raw).unwrap().bytes(), largest.as_slice());
        let mut oversized = raw.clone();
        oversized[49..53].copy_from_slice(&(65_537u32).to_le_bytes());
        assert!(matches!(open(b"correct horse", &oversized), Err(VaultError::Format(_))));
    }

    #[test]
    fn old_vault_magic_version_and_kdf_labels_are_refused() {
        let mut old_magic = sealed();
        old_magic[..8].copy_from_slice(b"R9VAULT\n");
        assert!(matches!(open(b"correct horse", &old_magic), Err(VaultError::Format(_))));

        let mut versioned = sealed();
        versioned.insert(8, 1);
        assert!(matches!(open(b"correct horse", &versioned), Err(VaultError::Format(_))));

        let keys = old_keys(b"correct horse");
        let canonical_header = header(TEST_KDF, &[7; SALT_LEN], &[9; NONCE_LEN], SECRET.len());
        let old_labels = seal_with_keys(&keys, &canonical_header);
        assert_eq!(open(b"correct horse", &old_labels).err(), Some(VaultError::Authentication));

        let mut old_layout = Vec::new();
        old_layout.extend_from_slice(b"R9VAULT\n");
        old_layout.push(1);
        old_layout.extend_from_slice(&canonical_header[8..]);
        let old_vault = seal_with_keys(&keys, &old_layout);
        assert_eq!(old_vault.len(), HEADER_LEN + 1 + SECRET.len() + TAG_LEN);
        assert!(matches!(open(b"correct horse", &old_vault), Err(VaultError::Format(_))));

        let mut unknown_kdf = sealed();
        unknown_kdf[8] = 2;
        assert!(matches!(open(b"correct horse", &unknown_kdf), Err(VaultError::Format(_))));
    }

    #[test]
    fn tampering_anywhere_is_refused() {
        let raw = sealed();
        for at in [HEADER_LEN, raw.len() - 1, 21, 26, 37, 45] {
            let mut bad = raw.clone();
            bad[at] ^= 1;
            assert_eq!(
                open(b"correct horse", &bad).err(),
                Some(VaultError::Authentication),
                "{at}"
            );
        }
        let mut weaker = raw.clone();
        weaker[13] = 2;
        assert_eq!(open(b"correct horse", &weaker).err(), Some(VaultError::Authentication));
        let mut huge = raw.clone();
        huge[9..13].copy_from_slice(&u32::MAX.to_le_bytes());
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
