//! Loading a signed canonical `R9RBAC\0\0` policy from a file.
//!
//! The wire's decoder and evaluator live in `r9-rbac`; this module adds only
//! the daemon's trust edge. A policy is admitted only with its serving
//! directory snapshot (`users` and `users.sig` beside the policy file) and a
//! trusted Ed25519 root key named by `--rbac-key` or the sidecar
//! `<policy>.pub`. Without a key the file is refused. The directory signature
//! names the serving domain, issuer ID, and KID signed by that key; the policy
//! decoder then requires exact domain/issuer/KID/sequence/directory agreement.

use std::path::{Path, PathBuf};

use crypto::key::DalekEd25519;
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, Domain, IssuerId, KeyId, RootPin,
};
use fossil::rbac::CompiledPolicy;
use r9_rbac::{RBAC_HEADER_LEN, decode_and_verify};

/// A policy file and its trust key, verified and decoded.
pub fn load_policy(
    path: impl AsRef<Path>,
    trust_key: Option<[u8; 32]>,
) -> Result<CompiledPolicy, String> {
    let path = path.as_ref();
    let raw = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let key = match trust_key {
        Some(key) => key,
        None => sidecar_key(path).ok_or_else(|| {
            format!(
                "{}: no trust key (name --rbac-key or write {}.pub)",
                path.display(),
                path.display()
            )
        })?,
    };
    let users = std::fs::read(sibling(path, "users"))
        .map_err(|error| format!("{}: directory users: {error}", path.display()))?;
    let signature = std::fs::read(sibling(path, "users.sig"))
        .map_err(|error| format!("{}: directory signature: {error}", path.display()))?;
    decode_policy(&raw, key, &users, &signature)
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn sibling(path: &Path, name: &str) -> PathBuf {
    match path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

fn pin_from_directory_signature(
    signature: &[u8],
    key: [u8; 32],
) -> Result<RootPin, String> {
    if signature.len() != directory::HEADER_LEN {
        return Err("directory signature has the wrong length".to_string());
    }
    if &signature[..4] != b"R9US" || signature[4] != 0 || signature[5] != 0 {
        return Err("directory signature has an invalid canonical header".to_string());
    }
    let kid = u16::from_le_bytes([signature[6], signature[7]]);
    let kid = KeyId::new(kid).map_err(|_| "directory signature has zero kid".to_string())?;
    let domain = Domain(
        signature[16..32]
            .try_into()
            .map_err(|_| "directory signature has no domain".to_string())?,
    );
    let issuer_bytes: [u8; 16] = signature[32..48]
        .try_into()
        .map_err(|_| "directory signature has no issuer".to_string())?;
    let issuer_id = IssuerId::new(issuer_bytes)
        .map_err(|_| "directory signature has zero issuer".to_string())?;
    Ok(RootPin {
        domain,
        key: AuthorityKey { issuer_id, kid, ed25519_pub: key },
    })
}

/// Verify a canonical policy image with `key` and its signed serving directory.
pub fn decode_policy(
    raw: &[u8],
    key: [u8; 32],
    directory_body: &[u8],
    directory_signature: &[u8],
) -> Result<CompiledPolicy, String> {
    if raw.len() < RBAC_HEADER_LEN {
        return Err("policy image is shorter than its header".to_string());
    }
    let pin = pin_from_directory_signature(directory_signature, key)?;
    let directory = VerifiedDirectory::verify(directory_signature, directory_body, &pin, 0)
        .map_err(|error| format!("directory refused: {error:?}"))?;
    decode_and_verify(
        &DalekEd25519,
        raw,
        &pin.domain.0,
        0,
        u16::MAX,
        &pin,
        &directory,
    )
    .map_err(|error| format!("policy refused: {error:?}"))
}

/// The sidecar key `<path>.pub`: 32 raw bytes or 64 hex digits.
pub fn sidecar_key(path: &Path) -> Option<[u8; 32]> {
    let mut name = path.as_os_str().to_os_string();
    name.push(".pub");
    parse_key_file(Path::new(&name)).ok()
}

/// Read a key from a file: 32 raw bytes or 64 hex digits, whitespace
/// trimmed.
pub fn parse_key_file(path: impl AsRef<Path>) -> Result<[u8; 32], String> {
    let path = path.as_ref();
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() == 32 {
        return bytes.try_into().map_err(|_| "key is not 32 bytes".to_string());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("{}: not a key", path.display()))?;
    parse_key(text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Parse a key written as 64 hex digits.
pub fn parse_key(text: &str) -> Result<[u8; 32], String> {
    let text = text.trim();
    if !text.is_ascii() || text.len() != 64 {
        return Err(format!("expected 64 hex digits, got {}", text.len()));
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "not hex".to_string())?;
    }
    Ok(key)
}

/// The `--rbac-key` argument: 64 hex digits or a path to one.
pub fn trust_key_argument(value: &str) -> Result<[u8; 32], String> {
    match parse_key(value) {
        Ok(key) => Ok(key),
        Err(_) => parse_key_file(value),
    }
}

/// The path a policy file's sidecar would take, for an error's words.
pub fn sidecar_name(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".pub");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use crypto::identity::Uid;
    use crypto::identity::directory;
    use ds::idset64::IdSet64;
    use r9_rbac::{
        PermMask, PolicyTables, PrincipalRecord, ProviderRecord, ScopeMode, ScopeRecord,
        SigningParams, decode_and_verify, encode_signed_policy,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    const USERS: &[u8] = b"1:root::\n";
    const DIRECTORY_SEQ: u64 = 3;

    fn pin(seed: &[u8; 32]) -> RootPin {
        RootPin {
            domain: Domain::from_name("lab.r9"),
            key: AuthorityKey {
                issuer_id: IssuerId::new([0x11; 16]).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
            },
        }
    }

    fn tables(seed: &[u8; 32]) -> PolicyTables {
        let pin = pin(seed);
        PolicyTables {
            domain_hash: pin.domain.0,
            anon_perm_ceiling: PermMask::WALK,
            anon_role: None,
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: pin.domain.0,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::EMPTY,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes: vec![ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: r9_rbac::wire::scope_path_hash64(&pin.domain.0, "/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            }],
            scope_role_rules: Vec::new(),
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                uid: Uid::new(1).unwrap(),
                mapped_uid: Uid::new(1).unwrap(),
                projected_groups: IdSet64::new(),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            }],
            projections: Vec::new(),
            quota: r9_rbac::quota::QuotaPolicy::default(),
        }
    }

    fn signed(seq: u64) -> (Vec<u8>, [u8; 32], [u8; directory::HEADER_LEN], Vec<u8>) {
        let seed = [0x42u8; 32];
        let root = pin(&seed);
        let key = DalekEd25519.pubkey_from_seed(&seed);
        let signature = directory::sign(&root, DIRECTORY_SEQ, USERS, &seed).unwrap();
        let directory = VerifiedDirectory::verify(&signature, USERS, &root, DIRECTORY_SEQ).unwrap();
        let bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables(&seed),
            &directory,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        (bytes, key, signature, USERS.to_vec())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("fossilsrv-policy-{tag}-{}-{nanos}", std::process::id()))
    }

    fn write_fixture(
        dir: &Path,
        bytes: &[u8],
        key: [u8; 32],
        signature: &[u8],
        users: &[u8],
    ) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("policy.bin");
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(sidecar_name(&path), key).unwrap();
        std::fs::write(dir.join("users"), users).unwrap();
        std::fs::write(dir.join("users.sig"), signature).unwrap();
        path
    }

    #[test]
    fn a_signed_policy_loads_with_the_sidecar_key_and_directory() {
        let (bytes, key, signature, users) = signed(7);
        let dir = temp_dir("load");
        let path = write_fixture(&dir, &bytes, key, &signature, &users);
        assert_eq!(&bytes[..8], b"R9RBAC\0\0");
        let policy = load_policy(&path, None).expect("loads");
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(policy.scopes[0].canon_path, "/");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_wrong_key_or_no_key_is_refused() {
        let (bytes, _, signature, users) = signed(1);
        assert!(decode_policy(&bytes, [0u8; 32], &users, &signature).is_err());
        let dir = temp_dir("nokey");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("policy.bin");
        std::fs::write(&path, &bytes).unwrap();
        assert!(load_policy(&path, None).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keys_are_hex_or_thirty_two_raw_bytes() {
        let key = [0xAB; 32];
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(parse_key(&hex).unwrap(), key);
        assert!(parse_key("nope").is_err());
        let dir = temp_dir("key");
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("key.raw");
        std::fs::write(&raw, key).unwrap();
        assert_eq!(parse_key_file(&raw).unwrap(), key);
        assert_eq!(trust_key_argument(raw.to_str().unwrap()).unwrap(), key);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_truncated_image_is_refused_before_a_slice() {
        let (bytes, key, signature, users) = signed(1);
        assert!(decode_policy(&bytes[..RBAC_HEADER_LEN - 1], key, &users, &signature).is_err());
        assert!(decode_policy(&[], key, &users, &signature).is_err());
    }

    #[test]
    fn old_images_and_labels_are_refused_without_fallback() {
        let (bytes, key, signature, users) = signed(1);
        let pin = pin(&[0x42u8; 32]);
        let mut old_magic = bytes.clone();
        old_magic[..8].copy_from_slice(b"R9RBAC01");
        assert!(decode_policy(&old_magic, key, &users, &signature).is_err());
        for version in [1u16, 2u16] {
            let mut versioned = bytes.clone();
            versioned[8..10].copy_from_slice(&version.to_le_bytes());
            assert!(decode_policy(&versioned, key, &users, &signature).is_err());
        }
        let mut old_directory = bytes.clone();
        if let Some(at) = old_directory.windows(8).position(|w| w == b"R9GROUP\0") {
            old_directory[at..at + 8].copy_from_slice(b"R9GROUP1");
        }
        assert!(decode_policy(&old_directory, key, &users, &signature).is_err());
        assert!(decode_and_verify(
            &DalekEd25519,
            &bytes,
            &pin.domain.0,
            0,
            u16::MAX,
            &pin,
            &VerifiedDirectory::verify(&signature, &users, &pin, 0).unwrap(),
        )
        .is_ok());
    }

    #[test]
    fn non_ascii_64_byte_key_is_refused_without_panicking() {
        let non_ascii = format!("a{}b", "é".repeat(31));
        assert_eq!(non_ascii.len(), 64);
        assert!(parse_key(&non_ascii).is_err());
    }
}
