//! Loading a signed `R9RBAC01` policy from a file.
//!
//! The wire's decoder and evaluator live in `r9-rbac`; this module adds
//! only the daemon's trust edge.  A policy is accepted when its Ed25519
//! signature verifies under the daemon's trust key: the one named by
//! `--rbac-key`, or the 32-byte key in the sidecar `<policy>.pub`.  Without
//! a key the file is refused — an unsigned or self-signed policy must not
//! become the server's law.
//!
//! The image's own header names its domain hash, which is covered by the
//! signature; the loader passes it to `decode_and_verify` so the evaluator's
//! domain check is satisfied without pinning a second copy here.  The
//! sequence floor is zero: the enforcer's atomic swap refuses a policy whose
//! `policy_seq` is older than the active one, so a reload cannot go back.

use std::path::{Path, PathBuf};

use crypto::cert::DalekEd25519;
use fossil::rbac::CompiledPolicy;
use r9_rbac::{RBAC_HEADER_LEN, decode_and_verify};

/// The offset of the header's domain hash, signed as part of `raw[0..96]`.
const DOMAIN_HASH_AT: usize = 32;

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
    decode_policy(&raw, key).map_err(|error| format!("{}: {error}", path.display()))
}

/// Verify and decode an image with `key`.
pub fn decode_policy(raw: &[u8], key: [u8; 32]) -> Result<CompiledPolicy, String> {
    if raw.len() < RBAC_HEADER_LEN {
        return Err("policy image is shorter than its header".to_string());
    }
    let domain: [u8; 16] = raw
        .get(DOMAIN_HASH_AT..DOMAIN_HASH_AT + 16)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("policy image has no domain hash")?;
    decode_and_verify(&DalekEd25519, raw, &domain, 0, |_| Some(key))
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
    use crypto::cert::{DalekEd25519, Ed25519Signer, hash_auth_domain};
    use r9_rbac::{PolicyTables, ScopeMode, ScopeRecord, SigningParams, encode_signed_policy};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tables() -> PolicyTables {
        PolicyTables {
            domain_hash: hash_auth_domain("lab.r9"),
            anon_perm_ceiling: r9_rbac::PermMask::WALK,
            providers: Vec::new(),
            claim_maps: Vec::new(),
            scopes: vec![ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: 1,
                scope_mode: ScopeMode::LegacyGroups64,
                stateless_epoch: 1,
                flags: 0,
            }],
            scope_role_rules: Vec::new(),
            principals: Vec::new(),
        }
    }

    fn signed(seq: u64) -> (Vec<u8>, [u8; 32]) {
        let seed = [0x42u8; 32];
        let key = DalekEd25519.pubkey_from_seed(&seed);
        let bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables(),
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        (bytes, key)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("fossilsrv-policy-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn a_signed_policy_loads_with_the_sidecar_key() {
        let (bytes, key) = signed(7);
        let dir = temp_dir("load");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("policy.bin");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(sidecar_name(&path), key).unwrap();
        let policy = load_policy(&path, None).expect("loads");
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(policy.scopes[0].canon_path, "/");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_wrong_key_or_no_key_is_refused() {
        let (bytes, _) = signed(1);
        assert!(decode_policy(&bytes, [0u8; 32]).is_err());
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
        let (bytes, key) = signed(1);
        assert!(decode_policy(&bytes[..RBAC_HEADER_LEN - 1], key).is_err());
        assert!(decode_policy(&[], key).is_err());
    }

    #[test]
    fn non_ascii_64_byte_key_is_refused_without_panicking() {
        let non_ascii = format!("a{}b", "é".repeat(31));
        assert_eq!(non_ascii.len(), 64);
        assert!(parse_key(&non_ascii).is_err());
    }
}
