use super::*;
use crate::vault::{TEST_KDF, seal};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CrlFields, Gid, IssuerId, KeyId, Serial,
    Subject,
};
use ds::idset64::IdSet64;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const DOMAIN: &str = "vectors.test";
const ROOT: [u8; 32] = [0x42; 32];
const SUB: [u8; 32] = [0x53; 32];
const PRIVATE: [u8; 32] = [0x64; 32];
const BEACON_SEED: [u8; 32] = [0x77; 32];
const UID: u64 = (1 << 53) + 1;
const NOW: u64 = 1_000_000;
const USERS: &[u8] = b"1:low::\n9007199254740993:alice::\ng4294967297:import::low\n";
const FIELDS: CrlFields = CrlFields { seq: UID, current_epoch: 5, min_valid_epoch: 2 };

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn key(id: u8, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([id; 16]).unwrap(),
        kid: KeyId::new(7).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: Domain::from_name(DOMAIN), key: key(0x11, &ROOT) }
}

fn reference(issuer: AuthorityKey) -> CertificateRef {
    CertificateRef {
        domain: root().domain,
        issuer_id: issuer.issuer_id,
        serial: Serial::new(u64::MAX).unwrap(),
    }
}

fn credential(subject: Subject, groups: &IdSet64, ceiling: Option<&IdSet64>) -> Vec<u8> {
    credential_for(PRIVATE, subject, groups, ceiling)
}

fn credential_for(
    private: [u8; 32],
    subject: Subject,
    groups: &IdSet64,
    ceiling: Option<&IdSet64>,
) -> Vec<u8> {
    credential_for_pub(X25519.pubkey_from_secret(&private), subject, groups, ceiling)
}

fn credential_for_pub(
    public: [u8; 32],
    subject: Subject,
    groups: &IdSet64,
    ceiling: Option<&IdSet64>,
) -> Vec<u8> {
    credential_for_pub_with_beacon(
        public,
        DalekEd25519.pubkey_from_seed(&BEACON_SEED),
        subject,
        groups,
        ceiling,
    )
}

fn credential_for_pub_with_beacon(
    public: [u8; 32],
    beacon_pub: [u8; 32],
    subject: Subject,
    groups: &IdSet64,
    ceiling: Option<&IdSet64>,
) -> Vec<u8> {
    let sub = key(0x22, &SUB);
    let sign = |subject, issuer: AuthorityKey, groups: &IdSet64, seed| {
        let static_x25519_pub = if matches!(subject, Subject::Authority(_)) {
            X25519.pubkey_from_secret(&[3; 32])
        } else {
            public
        };
        let beacon_signing_pub =
            if matches!(subject, Subject::Authority(_)) { [0; 32] } else { beacon_pub };
        let fields = CertificateFields {
            reference: reference(issuer),
            issuer_kid: issuer.kid,
            valid_from: 2,
            expires: 8,
            static_x25519_pub,
            beacon_signing_pub,
            subject,
        };
        BundledCertificate::sign(fields, groups, seed).unwrap()
    };
    let parent = ceiling.map(|g| sign(Subject::Authority(sub), root().key, g, &ROOT));
    let leaf = if parent.is_some() {
        sign(subject, sub, groups, &SUB)
    } else {
        sign(subject, root().key, groups, &ROOT)
    };
    ParsedCredential::new(leaf, parent).unwrap().to_bytes().unwrap()
}

fn user() -> Subject {
    Subject::User(Uid::new(UID).unwrap())
}

pub(super) fn direct() -> Vec<u8> {
    credential(user(), &set(&[0, 63, 64, 4294967297, u64::MAX]), None)
}

fn crl(fields: CrlFields, uids: &[u64], revoked: &[(IssuerId, &IdSet64)]) -> Vec<u8> {
    fields.sign(&root(), &set(uids), revoked, &ROOT).unwrap()
}

fn vault() -> LoginVault {
    let mut vault = LoginVault::new(DOMAIN, root(), 6, None).unwrap();
    vault.publish_crl(&crl(FIELDS, &[], &[]), NOW, NOW).unwrap();
    vault
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Files {
    dir: PathBuf,
    path: PathBuf,
    signature: [u8; directory::HEADER_LEN],
}

impl Drop for Files {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

impl Files {
    fn new(bytes: &[u8]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("factotum-identity-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("mesh.vault");
        let signature = directory::sign(&root(), UID, USERS, &ROOT).unwrap();
        let files = Self { dir, path, signature };
        files.stage(bytes);
        files
    }

    fn stage(&self, bytes: &[u8]) -> String {
        let digest = hex(&blake3_hash(bytes));
        fs::write(self.dir.join(&digest), bytes).unwrap();
        let issuer = if bytes[12] == 2 { key(0x22, &SUB) } else { root().key };
        let line = format!(
            "key proto=mesh_id dom={DOMAIN} uid={UID} issuer={} serial={} cred={digest} !priv={} !sign={}\n",
            issuer.issuer_id,
            u64::MAX,
            hex(&PRIVATE),
            hex(&BEACON_SEED)
        );
        self.protect(&line);
        line
    }

    fn protect(&self, line: &str) {
        let raw = seal(b"test", line.as_bytes(), TEST_KDF, [7; 16], [9; 12]).unwrap();
        fs::write(&self.path, raw).unwrap();
    }

    fn request(&self) -> Unlock<'_> {
        Unlock {
            path: &self.path,
            passphrase: b"test",
            user: "alice",
            users: USERS,
            signature: &self.signature,
            now_unix: NOW,
        }
    }
}

#[test]
fn sealed_reference_retains_exact_wide_principal_and_grants() {
    let bytes = direct();
    let files = Files::new(&bytes);
    let mut vault = vault();
    let id = vault.unlock(files.request()).unwrap();
    assert_eq!((id.uid.get(), id.leaf, id.authority), (UID, reference(root().key), None));
    assert_eq!((id.epoch, id.crl_sequence, id.directory.sequence), (6, UID, UID));
    fs::remove_file(files.dir.join(companion_basename(&bytes))).unwrap();
    let (raw, verified) = vault.verified(NOW).unwrap();
    assert_eq!(raw, bytes);
    for gid in [0, 63, 64, 4294967297, u64::MAX] {
        assert!(verified.grants_group(root().domain, Gid(gid)));
    }
    assert!(!verified.grants_group(root().domain, Gid(1)));
    vault.lock();
    assert_eq!(vault.verified(NOW).err(), Some(Error::Locked));
}

#[test]
fn maximum_delegated_companion_stays_outside_plaintext() {
    let groups = set(&(0..7 * 65536 + 8088).step_by(2).collect::<Vec<_>>());
    let bytes = credential(user(), &groups, Some(&groups));
    assert_eq!(bytes.len(), 131_600);
    let files = Files::new(&bytes);
    assert!(fs::metadata(&files.path).unwrap().len() < 512);
    let mut vault = vault();
    let id = vault.unlock(files.request()).unwrap();
    assert_eq!(id.authority, Some(reference(root().key)));
    assert_eq!(id.leaf, reference(key(0x22, &SUB)));
    let (raw, verified) = vault.verified(NOW).unwrap();
    assert_eq!(raw, bytes);
    assert_eq!(verified.granted_groups().len(), groups.len());
}

#[test]
fn preflight_rejects_out_of_range_lengths_without_reading_a_body() {
    for (count, len) in [(1, 303u32), (2, 591), (1, 65_809), (2, 131_601), (3, u32::MAX)] {
        let mut head = [0; 16];
        head[..8].copy_from_slice(b"R9CRED\0\0");
        head[8..12].copy_from_slice(&len.to_le_bytes());
        head[12] = count;
        assert_eq!(read_companion(&head[..], ""), Err(Error::Companion));
    }
    let mut old_magic = [0; 16];
    old_magic[..8].copy_from_slice(b"R9CRED02");
    old_magic[8..12].copy_from_slice(&304u32.to_le_bytes());
    old_magic[12] = 1;
    assert_eq!(read_companion(&old_magic[..], ""), Err(Error::Companion));

    let mut reserved = [0; 16];
    reserved[..8].copy_from_slice(b"R9CRED\0\0");
    reserved[8..12].copy_from_slice(&304u32.to_le_bytes());
    reserved[12] = 1;
    for at in 13..16 {
        let mut head = reserved;
        head[at] = 1;
        assert_eq!(read_companion(&head[..], ""), Err(Error::Companion), "{at}");
    }

    let files = Files::new(&direct());
    let mut raw = fs::read(&files.path).unwrap();
    raw[HEADER_LEN - 4..HEADER_LEN].copy_from_slice(&65537u32.to_le_bytes());
    fs::write(&files.path, raw).unwrap();
    assert!(matches!(vault().unlock(files.request()), Err(Error::Vault(VaultError::Format(_)))));
}

#[test]
fn companion_is_required_exact_and_authenticated_before_parsing() {
    let bytes = direct();
    let files = Files::new(&bytes);
    let mut vault = vault();
    let path = files.dir.join(companion_basename(&bytes));
    fs::remove_file(&path).unwrap();
    let wrong = Unlock { passphrase: b"bad", ..files.request() };
    assert_eq!(vault.unlock(wrong), Err(Error::Vault(VaultError::Authentication)));
    assert_eq!(vault.unlock(files.request()), Err(Error::Io(std::io::ErrorKind::NotFound)));
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(vault.unlock(files.request()), Err(Error::Io(std::io::ErrorKind::UnexpectedEof)));
    fs::write(&path, [&bytes[..], &[0]].concat()).unwrap();
    assert_eq!(vault.unlock(files.request()), Err(Error::Io(std::io::ErrorKind::InvalidData)));
    let mut bad = bytes.clone();
    bad[16 + 192] ^= 1;
    fs::write(&path, &bad).unwrap();
    assert_eq!(vault.unlock(files.request()), Err(Error::Digest));
    files.stage(&bad);
    assert_eq!(vault.unlock(files.request()), Err(Error::Credential(CredentialError::Signature)));
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() ^= 1;
    files.stage(&bad);
    assert_eq!(vault.unlock(files.request()), Err(Error::Credential(CredentialError::GroupDigest)));
    files.stage(&bytes[16..]);
    assert_eq!(vault.unlock(files.request()), Err(Error::Companion));
    let mut old_credential = bytes.clone();
    old_credential[..8].copy_from_slice(b"R9CRED02");
    files.stage(&old_credential);
    assert_eq!(vault.unlock(files.request()), Err(Error::Companion));
    let mut reserved = bytes.clone();
    reserved[13] = 1;
    files.stage(&reserved);
    assert_eq!(vault.unlock(files.request()), Err(Error::Companion));
    let mut reserved = bytes.clone();
    reserved[15] = 1;
    files.stage(&reserved);
    assert_eq!(vault.unlock(files.request()), Err(Error::Companion));
    assert_eq!(vault.verified(NOW).err(), Some(Error::Locked));
}

#[test]
fn only_one_canonical_protected_binding_is_accepted() {
    let bytes = direct();
    let files = Files::new(&bytes);
    let line = files.stage(&bytes);
    let digest = companion_basename(&bytes);
    let mut vault = vault();
    for bad in [
        line.repeat(2),
        line.replace("proto=mesh_id", "proto=mesh_id_v2"),
        line.replace("uid=", "uid=0"),
        line.replace(&format!("uid={UID}"), "uid=0"),
        line.replace("uid=", "uid=+"),
        line.replace("serial=", "serial=+"),
        line.replace(&format!("serial={}", u64::MAX), "serial=0"),
        line.replace("cred=", "cert="),
        line.replace(&digest, &digest.to_uppercase()),
        line.replace(&digest, &format!("../{}", &digest[3..])),
        line.replace(" !priv=", " uid=1 !priv="),
        line.replace('\n', " mask=1\n"),
        line.replace(&format!(" !sign={}", hex(&BEACON_SEED)), ""),
        line.replace(&hex(&BEACON_SEED), &hex(&[0xab; 32]).to_uppercase()),
        line.replace(&hex(&BEACON_SEED), &format!("{}00", &hex(&BEACON_SEED))),
        line.replace(&hex(&PRIVATE), &hex(&[0u8; 32])),
        line.replace(&hex(&BEACON_SEED), &hex(&[0u8; 32])),
        format!(
            "key proto=mesh_id dom={DOMAIN} role=client !priv={} cert={}\n",
            hex(&PRIVATE),
            hex(&bytes)
        ),
    ] {
        files.protect(&bad);
        assert_eq!(vault.unlock(files.request()), Err(Error::Entry), "{bad}");
    }
    for bad in [
        line.replace(&UID.to_string(), "1"),
        line.replace(&u64::MAX.to_string(), "4294967295"),
        line.replace(&root().key.issuer_id.to_string(), &key(0x22, &SUB).issuer_id.to_string()),
    ] {
        files.protect(&bad);
        assert_eq!(vault.unlock(files.request()), Err(Error::IdentityMismatch));
    }
    files.protect(&line.replace(DOMAIN, "Vectors.test"));
    assert_eq!(vault.unlock(files.request()), Err(Error::Domain));
    files.protect(&line.replace(&hex(&PRIVATE), &hex(&[0xab; 32])));
    assert_eq!(vault.unlock(files.request()), Err(Error::Credential(CredentialError::KeyBinding)));
    files.protect(&line.replace(&hex(&BEACON_SEED), &hex(&[0xcd; 32])));
    assert_eq!(vault.unlock(files.request()), Err(Error::Credential(CredentialError::KeyBinding)));
    files.stage(&credential(Subject::Node, &set(&[]), None));
    assert_eq!(vault.unlock(files.request()), Err(Error::IdentityMismatch));
    files.stage(&credential(user(), &set(&[1 << 40]), Some(&set(&[0]))));
    assert_eq!(
        vault.unlock(files.request()),
        Err(Error::Credential(CredentialError::GroupEscalation))
    );
}

#[test]
fn trusted_root_and_fresh_list_are_mandatory_on_every_attempt() {
    let files = Files::new(&direct());
    assert!(matches!(LoginVault::new("other", root(), 1, None), Err(Error::Domain)));
    let mut vault = LoginVault::new(DOMAIN, root(), 1, None).unwrap();
    assert!(matches!(vault.unlock(files.request()), Err(Error::Crl(CrlError::Freshness(_)))));
    let list = crl(FIELDS, &[], &[]);
    for other in [
        AuthorityKey { kid: KeyId::new(8).unwrap(), ..root().key },
        key(0x12, &ROOT),
        key(0x11, &SUB),
    ] {
        let pin = RootPin { key: other, ..root() };
        let mut wrong = LoginVault::new(DOMAIN, pin, 1, None).unwrap();
        assert!(wrong.publish_crl(&list, NOW, NOW).is_err());
        let signer = if other.ed25519_pub == root().key.ed25519_pub { &ROOT } else { &SUB };
        let own = FIELDS.sign(&pin, &set(&[]), &[], signer).unwrap();
        wrong.publish_crl(&own, NOW, NOW).unwrap();
        assert!(matches!(wrong.unlock(files.request()), Err(Error::Credential(_))));
    }
    vault.publish_crl(&list, NOW, NOW).unwrap();
    assert_eq!(vault.unlock(files.request()).unwrap().epoch, 5);
    let later = NOW + 3 * 86_400;
    let old = Unlock { now_unix: later, ..files.request() };
    assert!(matches!(vault.unlock(old), Err(Error::Crl(CrlError::Freshness(_)))));
    assert!(matches!(vault.verified(later), Err(Error::Crl(CrlError::Freshness(_)))));
    let mut expired = LoginVault::new(DOMAIN, root(), 9, None).unwrap();
    expired.publish_crl(&list, NOW, NOW).unwrap();
    assert_eq!(
        expired.unlock(files.request()),
        Err(Error::Credential(CredentialError::OutsideValidity))
    );
    let raised = crl(CrlFields { min_valid_epoch: 3, seq: UID + 1, ..FIELDS }, &[], &[]);
    vault.publish_crl(&raised, NOW, NOW).unwrap();
    assert_eq!(vault.publish_crl(&list, NOW, NOW), Err(Error::Crl(CrlError::SequenceRollback)));
    assert_eq!(
        vault.unlock(files.request()),
        Err(Error::Credential(CredentialError::BelowEpochFloor))
    );
}

#[test]
fn stale_restart_preserves_revocation_floors_until_verified_refresh() {
    let files = Files::new(&direct());
    let earlier = NOW - 3 * 86_400;
    let list = crl(FIELDS, &[], &[]);
    let mut vault = LoginVault::restore(DOMAIN, root(), 1, None, &list, earlier).unwrap();
    assert!(matches!(vault.unlock(files.request()), Err(Error::Crl(CrlError::Freshness(_)))));
    let rollback = crl(CrlFields { seq: UID - 1, ..FIELDS }, &[], &[]);
    let conflict = crl(FIELDS, &[UID], &[]);
    assert_eq!(vault.publish_crl(&rollback, NOW, NOW), Err(Error::Crl(CrlError::SequenceRollback)));
    assert_eq!(vault.publish_crl(&conflict, NOW, NOW), Err(Error::Crl(CrlError::SequenceConflict)));
    let lower = crl(CrlFields { seq: UID + 1, min_valid_epoch: 1, ..FIELDS }, &[], &[]);
    assert_eq!(vault.publish_crl(&lower, NOW, NOW), Err(Error::Crl(CrlError::FloorRollback)));
    vault.publish_crl(&list, NOW, NOW).unwrap();
    vault.unlock(files.request()).unwrap();
}

#[test]
fn rechecks_full_uid_and_both_issuer_qualified_references() {
    let files = Files::new(&credential(user(), &set(&[]), Some(&set(&[]))));
    let next = CrlFields { seq: UID + 1, ..FIELDS };
    for issuer in [root().key, key(0x22, &SUB)] {
        let mut vault = vault();
        vault.unlock(files.request()).unwrap();
        let list = crl(next, &[], &[(issuer.issuer_id, &set(&[u64::MAX]))]);
        vault.publish_crl(&list, NOW, NOW).unwrap();
        let error = Error::Credential(CredentialError::RevokedCertificate(reference(issuer)));
        assert_eq!(vault.unlock(files.request()).unwrap_err(), error);
        assert_eq!(vault.verified(NOW).err(), Some(error));
    }
    let mut vault = vault();
    let unrelated = crl(next, &[1], &[(key(0x33, &SUB).issuer_id, &set(&[u64::MAX]))]);
    vault.publish_crl(&unrelated, NOW, NOW).unwrap();
    vault.unlock(files.request()).unwrap();
    let revoked = crl(CrlFields { seq: UID + 2, ..FIELDS }, &[1, UID], &[]);
    vault.publish_crl(&revoked, NOW, NOW).unwrap();
    assert_eq!(
        vault.verified(NOW).err(),
        Some(Error::Credential(CredentialError::RevokedUser(
            root().domain,
            Uid::new(UID).unwrap()
        )))
    );
}

#[test]
fn signed_directory_is_exact_and_rollback_checked_across_lock() {
    let files = Files::new(&direct());
    let mut vault = vault();
    for user in ["low", "Alice", "import", "none"] {
        assert_eq!(vault.unlock(Unlock { user, ..files.request() }), Err(Error::Name));
    }
    let mut sig = files.signature;
    sig[4] = 1;
    assert_eq!(
        vault.unlock(Unlock { signature: &sig, ..files.request() }),
        Err(Error::Directory(directory::Error::Unsupported))
    );
    let altered = b"1:low::\n9007199254740993:ALICE::\ng4294967297:import::low\n";
    assert_eq!(
        vault.unlock(Unlock { users: altered, ..files.request() }),
        Err(Error::Directory(directory::Error::BodyDigest))
    );
    let stamp = vault.unlock(files.request()).unwrap().directory;
    vault.lock();
    let other = directory::sign(&root(), UID, altered, &ROOT).unwrap();
    assert_eq!(
        vault.unlock(Unlock {
            users: altered,
            signature: &other,
            user: "ALICE",
            ..files.request()
        }),
        Err(Error::DirectoryConflict)
    );
    let older = directory::sign(&root(), UID - 1, USERS, &ROOT).unwrap();
    let mut restart = LoginVault::new(DOMAIN, root(), 1, Some(stamp)).unwrap();
    restart.publish_crl(&crl(FIELDS, &[], &[]), NOW, NOW).unwrap();
    assert_eq!(
        restart.unlock(Unlock { signature: &older, ..files.request() }),
        Err(Error::Directory(directory::Error::Stale))
    );
    restart.unlock(files.request()).unwrap();
}

#[test]
fn terminal_failure_and_interrupted_staging_keep_previous_key_and_bytes() {
    let old = direct();
    let files = Files::new(&old);
    let mut vault = vault();
    vault.unlock(files.request()).unwrap();
    let mut host = Vec::new();
    let replacement = [0x88; 32];
    let next = credential_for(replacement, user(), &set(&[42]), Some(&set(&[42])));
    let path = files.dir.join(companion_basename(&next));
    let line = files.stage(&next);
    fn attempt<'a>(
        vault: &'a mut LoginVault,
        files: &Files,
        host: &mut Vec<String>,
    ) -> Result<&'a Identity, Error> {
        vault.unlock_with(files.request(), |name| {
            host.push(name.into());
            if host.len() == 1 { Err("declined".into()) } else { Ok(()) }
        })
    }
    assert_eq!(
        attempt(&mut vault, &files, &mut host).unwrap_err(),
        Error::Credential(CredentialError::KeyBinding)
    );
    files.protect(&line.replace(&hex(&PRIVATE), &hex(&replacement)));
    fs::write(&path, &next[..16]).unwrap();
    assert!(attempt(&mut vault, &files, &mut host).is_err());
    assert!(host.is_empty());
    assert_eq!(vault.verified(NOW).unwrap().0, old);
    fs::write(path, &next).unwrap();
    assert_eq!(
        attempt(&mut vault, &files, &mut host).unwrap_err(),
        Error::Host("declined".into())
    );
    assert_eq!(vault.verified(NOW).unwrap().0, old);
    attempt(&mut vault, &files, &mut host).unwrap();
    assert_eq!(host, ["alice", "alice"]);
    assert_eq!(vault.verified(NOW).unwrap().0, next);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn provision_publishes_canonical_profile_and_digest_companion() {
    use super::provision::{PendingIdentity, Publication, VAULT_NAME};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("factotum-provision-test-{}-{id}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();

    let pending = PendingIdentity::generate().unwrap();
    let bytes = credential_for_pub_with_beacon(
        pending.public_key(),
        pending.beacon_public_key(),
        user(),
        &set(&[7]),
        None,
    );
    let digest = companion_basename(&bytes);
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let target = Publication {
        directory: &dir,
        passphrase: b"test",
        now_unix: NOW,
        cancelled: &cancelled,
    };
    vault().provision(&pending, &bytes, target).unwrap();

    let slot = dir.join(&digest);
    assert_eq!(fs::read(&slot).unwrap(), bytes);
    assert_eq!(companion_basename(&fs::read(&slot).unwrap()), digest);
    assert_eq!(fs::metadata(&slot).unwrap().permissions().mode() & 0o777, 0o400);
    let raw = fs::read(dir.join(VAULT_NAME)).unwrap();
    assert_eq!(fs::metadata(dir.join(VAULT_NAME)).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(&raw[..8], b"R9VAULT\0");
    assert_eq!(raw[8], 1);

    let plain = open(b"test", &raw).unwrap();
    let line = std::str::from_utf8(plain.bytes()).unwrap();
    let prefix = format!(
        "key proto=mesh_id dom={DOMAIN} uid={UID} issuer={} serial={} cred={digest} !priv=",
        root().key.issuer_id,
        u64::MAX
    );
    assert!(line.starts_with(&prefix));
    let rest = line.strip_prefix(&prefix).unwrap().strip_suffix('\n').unwrap();
    let (priv_hex, sign_hex) = rest.split_once(" !sign=").unwrap();
    assert_eq!(priv_hex.len(), 64);
    assert_eq!(sign_hex.len(), 64);
    assert!(priv_hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert!(sign_hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let mut secret = [0u8; 32];
    for (i, byte) in secret.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&priv_hex[2 * i..2 * i + 2], 16).unwrap();
    }
    assert_eq!(X25519.pubkey_from_secret(&secret), pending.public_key());
    zeroize_bytes(&mut secret);
    let mut sign = [0u8; 32];
    for (i, byte) in sign.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&sign_hex[2 * i..2 * i + 2], 16).unwrap();
    }
    assert_eq!(DalekEd25519.pubkey_from_seed(&sign), pending.beacon_public_key());
    zeroize_bytes(&mut sign);
    assert_eq!(line.matches('\n').count(), 1);
    assert!(!line.contains("mesh_id_v2"));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}
