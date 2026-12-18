//! The domain-signed user directory: `/n/dom/<dom>/users` and its detached
//! `users.sig` (LOGIN-MESH-DESIGN §4 option N1).
//!
//! `users` is Harvey `/adm/users` text, one `id:name:leader:members` row per
//! line, so a file server can serve it as `/adm/users` unchanged.  The `id`
//! of a user row is the decimal `MeshCert` principal uid; the `id` of a group
//! row is `g<bit>`, the `groups_mask` bit (0..=63) the group name labels.
//!
//! `users.sig` is a 144-byte [`SignedUsersHeader`], shaped like the CRL's
//! [`crate::cert::SignedCrlHeader`]: magic `R9US`, a monotonic `seq`, the
//! domain hash, the body length and BLAKE3 digest, and an Ed25519 signature
//! by the domain CA over bytes 0..80 under `"r9 mesh users sig"`.
//!
//! The directory only names principals.  Authorization still comes from the
//! certificate's `groups_mask` and RBAC: [`UserDirectory::group_names`] maps
//! mask bits to names and never reads group membership lists.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cert::{Ed25519Signer, Ed25519Verifier, hash_auth_domain};
use crate::mac::Blake3;

/// The signature file's magic.
pub const SIGNED_USERS_MAGIC: [u8; 4] = *b"R9US";
/// The signature file's version.
pub const SIGNED_USERS_VERSION: u8 = 1;
/// The signed header body length.
pub const SIGNED_USERS_TBS_LEN: usize = 80;
/// The whole detached signature file: 80-byte body + 64-byte signature.
pub const SIGNED_USERS_HDR_LEN: usize = 144;
/// The directory signature domain separator.
pub const USERS_SIGN_DOMAIN: &[u8] = b"r9 mesh users sig";
/// The longest Plan 9 user name (`ANAMELEN - 1`).
pub const MAX_NAME_LEN: usize = 27;
/// The largest directory body accepted.
pub const MAX_USERS_BODY: usize = 1 << 20;
/// The principal uid no directory row may name: `NODE`-only certificates.
pub const NODE_UID: u32 = 0;
/// The roads anonymous principal (`r9_rbac::ANON_UID`).
pub const ANON_UID: u32 = 0xFFFF_FFFF;

/// A directory refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UserDirError {
    /// The signature file is not 144 bytes.
    Truncated,
    /// The magic, version or reserved bytes are wrong.
    MagicOrVersionInvalid,
    /// The signature names another domain.
    DomainMismatch,
    /// The issuer key id is not a trusted authority key.
    UnknownIssuerKey(u16),
    /// The Ed25519 signature did not verify.
    SignatureInvalid,
    /// The body length or digest does not match the header.
    BodyMismatch,
    /// The directory's sequence is older than one already accepted.
    StaleSequence { incoming: u64, current: u64 },
    /// The body is not a well-formed directory.
    Malformed { line: usize, reason: String },
}

impl core::fmt::Display for UserDirError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Truncated => f.write_str("users.sig truncated"),
            Self::MagicOrVersionInvalid => f.write_str("users.sig magic or version invalid"),
            Self::DomainMismatch => f.write_str("users.sig names another domain"),
            Self::UnknownIssuerKey(kid) => write!(f, "users.sig issuer kid {kid} unknown"),
            Self::SignatureInvalid => f.write_str("users.sig signature invalid"),
            Self::BodyMismatch => f.write_str("users body does not match its signature"),
            Self::StaleSequence { incoming, current } => {
                write!(f, "users seq {incoming} is older than accepted seq {current}")
            }
            Self::Malformed { line, reason } => write!(f, "users line {line}: {reason}"),
        }
    }
}

/// One row's `id` column.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RowId {
    /// A principal uid.
    User(u32),
    /// A `groups_mask` bit.
    Group(u8),
}

impl RowId {
    fn parse(s: &str) -> Result<RowId, String> {
        if let Some(bit) = s.strip_prefix('g') {
            if bit.is_empty() || !bit.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("group id {s} is not g<bit>"));
            }
            let bit: u8 = bit.parse().map_err(|_| format!("group id {s} is not g<bit>"))?;
            if bit > 63 {
                return Err(format!("group bit {bit} is outside 0..=63"));
            }
            return Ok(RowId::Group(bit));
        }
        if s.is_empty()
            || !s.bytes().all(|b| b.is_ascii_digit())
            || (s.len() > 1 && s.starts_with('0'))
        {
            return Err(format!("id {s} is neither a decimal uid nor g<bit>"));
        }
        let uid: u32 = s.parse().map_err(|_| format!("uid {s} does not fit u32"))?;
        if uid == NODE_UID || uid == ANON_UID {
            return Err(format!("uid {uid} is reserved"));
        }
        Ok(RowId::User(uid))
    }

    fn render(self) -> String {
        match self {
            RowId::User(uid) => uid.to_string(),
            RowId::Group(bit) => format!("g{bit}"),
        }
    }
}

/// One `id:name:leader:members` row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserRow {
    /// The principal uid or group bit.
    pub id: RowId,
    /// The Plan 9 name.
    pub name: String,
    /// The group leader's name, or empty.
    pub leader: String,
    /// The member names (informational: never an authorization source).
    pub members: Vec<String>,
}

/// Whether `name` may appear in a directory: 1..=27 bytes of
/// `[A-Za-z0-9._-]` starting with a letter, and not `none`.  A leading
/// letter keeps every name distinct from the decimal-uid fallback.
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_NAME_LEN
        && bytes[0].is_ascii_alphabetic()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "none"
}

/// A parsed, validated directory.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UserDirectory {
    rows: Vec<UserRow>,
}

impl UserDirectory {
    /// An empty directory.
    pub fn new() -> UserDirectory {
        UserDirectory::default()
    }

    /// The rows, users by uid then groups by bit.
    pub fn rows(&self) -> &[UserRow] {
        &self.rows
    }

    /// Parse and validate `/adm/users` text.  Blank lines are skipped.
    pub fn parse(text: &str) -> Result<UserDirectory, UserDirError> {
        let mut dir = UserDirectory::new();
        for (i, line) in text.lines().enumerate() {
            let malformed = |reason: String| UserDirError::Malformed { line: i + 1, reason };
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() != 4 {
                return Err(malformed("want id:name:leader:members".to_string()));
            }
            let id = RowId::parse(fields[0]).map_err(malformed)?;
            let members = if fields[3].is_empty() {
                Vec::new()
            } else {
                fields[3].split(',').map(str::to_string).collect()
            };
            let row =
                UserRow { id, name: fields[1].to_string(), leader: fields[2].to_string(), members };
            dir.insert(row).map_err(malformed)?;
        }
        dir.check_references().map_err(|reason| UserDirError::Malformed { line: 0, reason })?;
        Ok(dir)
    }

    fn insert(&mut self, row: UserRow) -> Result<(), String> {
        if !valid_name(&row.name) {
            return Err(format!("bad name {:?}", row.name));
        }
        if self.rows.iter().any(|r| r.id == row.id) {
            return Err(format!("duplicate id {}", row.id.render()));
        }
        if self.rows.iter().any(|r| r.name == row.name) {
            return Err(format!("duplicate name {}", row.name));
        }
        let at = self.rows.partition_point(|r| r.id < row.id);
        self.rows.insert(at, row);
        Ok(())
    }

    fn check_references(&self) -> Result<(), String> {
        for row in &self.rows {
            let refs = core::iter::once(&row.leader).filter(|l| !l.is_empty()).chain(&row.members);
            for name in refs {
                if !self.rows.iter().any(|r| &r.name == name) {
                    return Err(format!("{} names unknown {name:?}", row.name));
                }
            }
        }
        Ok(())
    }

    /// Add a row (the `domctl users add` verb).
    pub fn add(&mut self, row: UserRow) -> Result<(), String> {
        let mut next = self.clone();
        next.insert(row)?;
        next.check_references()?;
        *self = next;
        Ok(())
    }

    /// Remove the row named `name` and every reference to it.
    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        let before = self.rows.len();
        self.rows.retain(|r| r.name != name);
        if self.rows.len() == before {
            return Err(format!("no row named {name}"));
        }
        for row in &mut self.rows {
            if row.leader == name {
                row.leader.clear();
            }
            row.members.retain(|m| m != name);
        }
        Ok(())
    }

    /// The Harvey `/adm/users` text, one row per line.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(&row.id.render());
            out.push(':');
            out.push_str(&row.name);
            out.push(':');
            out.push_str(&row.leader);
            out.push(':');
            out.push_str(&row.members.join(","));
            out.push('\n');
        }
        out
    }

    /// The directory name of principal `uid`, if listed.
    pub fn name_of(&self, uid: u32) -> Option<&str> {
        self.rows.iter().find(|r| r.id == RowId::User(uid)).map(|r| r.name.as_str())
    }

    /// The group names that label the set bits of `groups_mask`.
    pub fn group_names(&self, groups_mask: u64) -> Vec<&str> {
        self.rows
            .iter()
            .filter_map(|r| match r.id {
                RowId::Group(bit) if groups_mask & (1u64 << bit) != 0 => Some(r.name.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The Plan 9 user name of principal `uid` for non-interactive mesh access:
/// its directory row, else the decimal uid (never a name the client
/// asserted).  Owner decision Q1.
pub fn principal_name(dir: Option<&UserDirectory>, uid: u32) -> String {
    match dir.and_then(|d| d.name_of(uid)) {
        Some(name) => name.to_string(),
        None => uid.to_string(),
    }
}

/// The name an interactive login (console, cpu, rexexec) may take: only a
/// directory row, with no fallback.  Owner decision Q1.
pub fn interactive_name(dir: Option<&UserDirectory>, uid: u32) -> Option<String> {
    dir.and_then(|d| d.name_of(uid)).map(str::to_string)
}

/// The 144-byte detached signature over a directory body.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SignedUsersHeader {
    /// 6..8: the signing authority key id.
    pub issuer_key_id: u16,
    /// 8..16: the strictly increasing directory sequence.
    pub seq: u64,
    /// 24..40: the auth-domain hash.
    pub domain_hash: [u8; 16],
    /// 40..44: the body's byte length.
    pub body_len: u32,
    /// 48..80: BLAKE3 over the body.
    pub body_blake3: [u8; 32],
    /// 80..144: Ed25519 over bytes 0..80.
    pub signature: [u8; 64],
}

impl SignedUsersHeader {
    /// The 80-byte signed body.  Bytes 5, 16..24 and 44..48 are zero.
    pub fn tbs_bytes(&self) -> [u8; SIGNED_USERS_TBS_LEN] {
        let mut out = [0u8; SIGNED_USERS_TBS_LEN];
        out[0..4].copy_from_slice(&SIGNED_USERS_MAGIC);
        out[4] = SIGNED_USERS_VERSION;
        out[6..8].copy_from_slice(&self.issuer_key_id.to_le_bytes());
        out[8..16].copy_from_slice(&self.seq.to_le_bytes());
        out[24..40].copy_from_slice(&self.domain_hash);
        out[40..44].copy_from_slice(&self.body_len.to_le_bytes());
        out[48..80].copy_from_slice(&self.body_blake3);
        out
    }

    /// The 144-byte wire form.
    pub fn to_bytes(&self) -> [u8; SIGNED_USERS_HDR_LEN] {
        let mut out = [0u8; SIGNED_USERS_HDR_LEN];
        out[..SIGNED_USERS_TBS_LEN].copy_from_slice(&self.tbs_bytes());
        out[SIGNED_USERS_TBS_LEN..].copy_from_slice(&self.signature);
        out
    }

    /// Sign `body` for `domain` at `seq` with the authority seed.
    pub fn sign<S: Ed25519Signer>(
        signer: &S,
        seed: &[u8; 32],
        issuer_key_id: u16,
        seq: u64,
        domain: &str,
        body: &[u8],
    ) -> SignedUsersHeader {
        let mut header = SignedUsersHeader {
            issuer_key_id,
            seq,
            domain_hash: hash_auth_domain(domain),
            body_len: body.len() as u32,
            body_blake3: body_digest(body),
            signature: [0; 64],
        };
        header.signature = signer.sign(seed, USERS_SIGN_DOMAIN, &header.tbs_bytes());
        header
    }

    /// Decode a signature file without verifying it (for `seq` bookkeeping).
    pub fn decode(raw: &[u8]) -> Result<SignedUsersHeader, UserDirError> {
        if raw.len() != SIGNED_USERS_HDR_LEN {
            return Err(UserDirError::Truncated);
        }
        if raw[0..4] != SIGNED_USERS_MAGIC
            || raw[4] != SIGNED_USERS_VERSION
            || raw[5] != 0
            || raw[16..24] != [0u8; 8]
            || raw[44..48] != [0u8; 4]
        {
            return Err(UserDirError::MagicOrVersionInvalid);
        }
        let mut header = SignedUsersHeader {
            issuer_key_id: u16::from_le_bytes([raw[6], raw[7]]),
            seq: 0,
            domain_hash: [0; 16],
            body_len: u32::from_le_bytes([raw[40], raw[41], raw[42], raw[43]]),
            body_blake3: [0; 32],
            signature: [0; 64],
        };
        let mut seq = [0u8; 8];
        seq.copy_from_slice(&raw[8..16]);
        header.seq = u64::from_le_bytes(seq);
        header.domain_hash.copy_from_slice(&raw[24..40]);
        header.body_blake3.copy_from_slice(&raw[48..80]);
        header.signature.copy_from_slice(&raw[80..144]);
        Ok(header)
    }
}

fn body_digest(body: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(body);
    hasher.finalize()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A directory whose signature verified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedUserDirectory {
    /// The accepted sequence: callers keep it as the next `min_accepted_seq`.
    pub seq: u64,
    /// The directory.
    pub directory: UserDirectory,
}

/// Verify `body` against its detached `sig` and parse it.
///
/// Refuses a wrong domain, an unknown kid, a bad signature, a body that is
/// not the signed one, a `seq` below `min_accepted_seq` (rollback) and a
/// malformed directory, in that order.
pub fn verify_signed<V: Ed25519Verifier>(
    ed25519: &V,
    sig: &[u8],
    body: &[u8],
    domain: &str,
    min_accepted_seq: u64,
    resolve_authority_key: impl FnOnce(u16) -> Option<[u8; 32]>,
) -> Result<VerifiedUserDirectory, UserDirError> {
    let header = SignedUsersHeader::decode(sig)?;
    if !ct_eq(&header.domain_hash, &hash_auth_domain(domain)) {
        return Err(UserDirError::DomainMismatch);
    }
    let authority = resolve_authority_key(header.issuer_key_id)
        .ok_or(UserDirError::UnknownIssuerKey(header.issuer_key_id))?;
    if !ed25519.verify_strict(
        &authority,
        USERS_SIGN_DOMAIN,
        &sig[..SIGNED_USERS_TBS_LEN],
        &header.signature,
    ) {
        return Err(UserDirError::SignatureInvalid);
    }
    if body.len() > MAX_USERS_BODY
        || body.len() != header.body_len as usize
        || !ct_eq(&body_digest(body), &header.body_blake3)
    {
        return Err(UserDirError::BodyMismatch);
    }
    if header.seq < min_accepted_seq {
        return Err(UserDirError::StaleSequence {
            incoming: header.seq,
            current: min_accepted_seq,
        });
    }
    let text = core::str::from_utf8(body)
        .map_err(|_| UserDirError::Malformed { line: 0, reason: "not UTF-8".to_string() })?;
    Ok(VerifiedUserDirectory { seq: header.seq, directory: UserDirectory::parse(text)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::DalekEd25519;

    const SEED: [u8; 32] = [0x11; 32];
    const DOM: &str = "d.example";
    const BODY: &str = "1001:alice::\n1002:bob::\ng0:staff:alice:alice,bob\ng5:ops::bob\n";

    fn ca_pub() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&SEED)
    }

    fn signed(body: &str, seq: u64) -> [u8; SIGNED_USERS_HDR_LEN] {
        SignedUsersHeader::sign(&DalekEd25519, &SEED, 1, seq, DOM, body.as_bytes()).to_bytes()
    }

    fn verify(sig: &[u8], body: &[u8], min: u64) -> Result<VerifiedUserDirectory, UserDirError> {
        verify_signed(&DalekEd25519, sig, body, DOM, min, |kid| (kid == 1).then(ca_pub))
    }

    #[test]
    fn signed_directory_verifies_and_maps_uids_and_groups() {
        let sig = signed(BODY, 4);
        let v = verify(&sig, BODY.as_bytes(), 4).expect("verifies");
        assert_eq!(v.seq, 4);
        assert_eq!(v.directory.name_of(1001), Some("alice"));
        assert_eq!(v.directory.group_names(0b10_0001), ["staff", "ops"]);
        assert_eq!(v.directory.group_names(0b10), Vec::<&str>::new());
        assert_eq!(v.directory.render(), BODY);
        assert_eq!(principal_name(Some(&v.directory), 1002), "bob");
    }

    #[test]
    fn an_unlisted_principal_is_its_decimal_uid() {
        let dir = UserDirectory::parse(BODY).unwrap();
        assert_eq!(principal_name(Some(&dir), 4011), "4011");
        assert_eq!(principal_name(None, 1001), "1001");
        assert_eq!(interactive_name(Some(&dir), 1001).as_deref(), Some("alice"));
        assert_eq!(interactive_name(Some(&dir), 4011), None, "no login without a row");
        assert_eq!(interactive_name(None, 1001), None);
    }

    #[test]
    fn tamper_wrong_key_and_wrong_domain_are_refused() {
        let sig = signed(BODY, 1);
        let mut body = BODY.as_bytes().to_vec();
        body[0] = b'2';
        assert_eq!(verify(&sig, &body, 0), Err(UserDirError::BodyMismatch));
        let mut bad_sig = sig;
        bad_sig[9] ^= 1;
        assert_eq!(verify(&bad_sig, BODY.as_bytes(), 0), Err(UserDirError::SignatureInvalid));
        let other = SignedUsersHeader::sign(&DalekEd25519, &[0x22; 32], 1, 1, DOM, BODY.as_bytes());
        assert_eq!(
            verify(&other.to_bytes(), BODY.as_bytes(), 0),
            Err(UserDirError::SignatureInvalid)
        );
        let foreign = SignedUsersHeader::sign(&DalekEd25519, &SEED, 1, 1, "x", BODY.as_bytes());
        assert_eq!(
            verify(&foreign.to_bytes(), BODY.as_bytes(), 0),
            Err(UserDirError::DomainMismatch)
        );
        let unknown = SignedUsersHeader::sign(&DalekEd25519, &SEED, 9, 1, DOM, BODY.as_bytes());
        assert_eq!(
            verify(&unknown.to_bytes(), BODY.as_bytes(), 0),
            Err(UserDirError::UnknownIssuerKey(9))
        );
        assert_eq!(verify(&sig[..100], BODY.as_bytes(), 0), Err(UserDirError::Truncated));
    }

    #[test]
    fn an_older_sequence_is_a_rollback() {
        let old = signed(BODY, 3);
        assert_eq!(
            verify(&old, BODY.as_bytes(), 5),
            Err(UserDirError::StaleSequence { incoming: 3, current: 5 })
        );
        assert!(verify(&old, BODY.as_bytes(), 3).is_ok(), "the accepted seq re-reads");
    }

    #[test]
    fn malformed_rows_are_refused() {
        for bad in [
            "1001:alice:\n",
            "0:root::\n",
            "4294967295:anon::\n",
            "01001:alice::\n",
            "g64:big::\n",
            "1001:1002::\n",
            "1001:none::\n",
            "1001:al ice::\n",
            "1001:alice::\n1001:bob::\n",
            "1001:alice::\n1002:alice::\n",
            "g0:staff:carol:\n",
            "1001:alice::\ng0:staff::alice,mallory\n",
        ] {
            assert!(UserDirectory::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn add_and_remove_keep_the_directory_valid() {
        let mut dir = UserDirectory::parse(BODY).unwrap();
        dir.add(UserRow {
            id: RowId::User(1000),
            name: "carol".to_string(),
            leader: String::new(),
            members: Vec::new(),
        })
        .unwrap();
        assert_eq!(dir.rows()[0].name, "carol", "rows stay sorted by id");
        assert!(
            dir.add(UserRow {
                id: RowId::Group(1),
                name: "x".to_string(),
                leader: String::new(),
                members: vec!["nobody".to_string()],
            })
            .is_err()
        );
        dir.remove("alice").unwrap();
        assert_eq!(dir.name_of(1001), None);
        assert!(!dir.render().contains("alice"), "references go with the row");
        assert!(dir.remove("alice").is_err());
        assert!(UserDirectory::parse(&dir.render()).is_ok());
    }
}
