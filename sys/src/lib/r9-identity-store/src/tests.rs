use super::*;
use crypto::crl::{EPOCH_SECS, MAX_CRL_AGE_EPOCHS};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CredentialError, Domain,
    GROUP_LIMITS, Gid, IssuerId, KeyId, MAX_CRL_ISSUERS, ParsedCredential, Revocations, Serial,
    Subject, Uid,
};
use membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const DOMAIN: &str = "store.test";
const WIDE: u64 = (1 << 53) + 1;
const IMPORT: u64 = (1 << 32) + 1;
const USERS: &[u8] = b"9007199254740993:wide::\ng4294967297:import::\n";
const NOW: u64 = 1_800_000_000;
const FIELDS: CrlFields = CrlFields { seq: 9, current_epoch: 7, min_valid_epoch: 2 };
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
const ROOT: u8 = 1;
const NEXT: u8 = 2;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let id = ID.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/store-{}-{id}", std::process::id()));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.join("domain")
    }

    fn store(&self) -> Store {
        let list = crl(ROOT, FIELDS, &[]);
        Store::create(self.path(), pin(ROOT), LIMITS, publication(&list, NOW), NOW).unwrap()
    }

    fn reopen(&self, expected: Checkpoint) -> Result<Store> {
        Store::open(self.path(), &[pin(ROOT)], LIMITS, expected)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn pin(key: u8) -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new([3; 16]).unwrap(),
            kid: KeyId::new(key.into()).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[key; 32]),
        },
    }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn crl(key: u8, fields: CrlFields, uids: &[u64]) -> Vec<u8> {
    let root = pin(key);
    fields.sign(&root, &set(uids), &[(root.key.issuer_id, &set(&[WIDE]))], &[key; 32]).unwrap()
}

fn publication(crl: &[u8], published_unix: u64) -> Publication<'_> {
    Publication { crl, published_unix }
}

#[test]
fn expiry_publication_preserves_unrelated_revocations_and_retries_across_restart() {
    let root = pin(ROOT);
    let dir = Temp::new();
    let bytes = crl(ROOT, FIELDS, &[WIDE]);
    let store = Store::create(dir.path(), root, LIMITS, publication(&bytes, NOW), NOW).unwrap();
    let before = store.checkpoint().unwrap();
    let expired = CertificateRef {
        domain: root.domain,
        issuer_id: IssuerId::new([2; 16]).unwrap(),
        serial: Serial::new(IMPORT).unwrap(),
    };
    let wrong = CertificateRef { domain: Domain::from_name("other.test"), ..expired };
    let seed = &[ROOT; 32];
    assert!(store.revoke_certificates(before.crl, &[expired, wrong], seed, NOW).is_err());
    assert!(store.revoke_certificates(before.crl, &[expired], &[NEXT; 32], NOW).is_err());
    assert_eq!(store.checkpoint().unwrap(), before);
    let (floor, signed) =
        store.revoke_certificates(before.crl, &[expired, expired], seed, NOW + 1).unwrap();
    assert_eq!(floor.fields, CrlFields { seq: FIELDS.seq + 1, ..FIELDS });
    assert!(matches!(
        store.revoke_certificates(before.crl, &[expired], seed, NOW + 2),
        Err(Error::Unwitnessed)
    ));
    drop(store);
    let store = dir.reopen(Checkpoint { crl: floor, ..before }).unwrap();
    assert_eq!(
        store.revoke_certificates(floor, &[expired], seed, NOW + 3).unwrap(),
        (floor, signed)
    );
    store
        .with_crl(NOW + 3, |list, _| {
            let other = CertificateRef { issuer_id: root.key.issuer_id, ..expired };
            assert!(list.is_user_revoked(root.domain, Uid::new(WIDE).unwrap()));
            assert!(list.is_certificate_revoked(CertificateRef {
                serial: Serial::new(WIDE).unwrap(),
                ..other
            }));
            assert!(list.is_certificate_revoked(expired));
            assert!(!list.is_certificate_revoked(other));
            assert!(!list.is_certificate_revoked(CertificateRef {
                serial: Serial::new(1).unwrap(),
                ..expired
            }));
        })
        .unwrap();
}

fn policy(sequence: u64) -> Policy {
    let domain = pin(ROOT).domain;
    let uid = Uid::new(WIDE).unwrap();
    Policy {
        domain,
        sequence,
        issued_epoch: 6,
        min_valid_epoch: 2,
        providers: vec![Provider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: set(&[IMPORT]),
        }],
        mappings: vec![Mapping { slot: 0, uid, mapped_uid: uid, projected: set(&[IMPORT]) }],
        projections: vec![],
    }
}

struct Signed<'a> {
    signature: [u8; directory::HEADER_LEN],
    users: &'a [u8],
    image: Vec<u8>,
}

impl<'a> Signed<'a> {
    fn sign(key: u8, users: &'a [u8], seq: u64, policy: Policy, limits: PolicyLimits) -> Self {
        let root = pin(key);
        let signature = directory::sign(&root, seq, users, &[key; 32]).unwrap();
        let labels = VerifiedLabels::verify_users(&root, DOMAIN, &signature, users, 1).unwrap();
        let image = policy.sign(&labels, &[key; 32], limits).unwrap();
        Self { signature, users, image }
    }

    fn pair(&self) -> Pair<'_> {
        Pair { signature: &self.signature, users: self.users, policy: &self.image }
    }
}

fn signed(directory: u64, seq: u64) -> Signed<'static> {
    Signed::sign(ROOT, USERS, directory, policy(seq), LIMITS)
}

#[test]
fn independent_witness_survives_restart_and_refuses_a_rolled_back_store() {
    let cache = Temp::new();
    let remote = Temp::new();
    let store = cache.store();
    let seed = &[9; 32];
    let public = DalekEd25519.pubkey_from_seed(seed);
    let first = store.checkpoint().unwrap();
    assert!(Witness::create(&cache.path().join("nested"), &store, seed).is_err());
    assert!(Witness::create(&remote.path(), &store, &[ROOT; 32]).is_err());
    let mut witness = Witness::create(&remote.path(), &store, seed).unwrap();
    let empty = witness.receipt().unwrap().to_vec();
    assert_eq!(verify_receipt(&empty, &public).unwrap(), first);
    assert!(Witness::open(&remote.path(), public, first).is_err());
    store.publish_pair(signed(1, 1).pair(), NOW).unwrap();
    let paired = store.checkpoint().unwrap();
    let receipt = witness.acknowledge(first, &store, seed).unwrap().to_vec();
    assert!(witness.acknowledge(first, &store, seed).is_err());
    assert_eq!(verify_receipt(&receipt, &public).unwrap(), paired);
    assert!(verify_receipt(&receipt[..receipt.len() - 1], &public).is_err());
    assert!(verify_receipt(&receipt, &pin(ROOT).key.ed25519_pub).is_err());
    for i in [0, 8, 42, 60, 300, RECEIPT_LEN - 1] {
        let mut wrong = receipt.clone();
        wrong[i] ^= 1;
        assert!(verify_receipt(&wrong, &public).is_err());
    }
    let old = ["crl", "crl.floor"].map(|f| fs::read(cache.path().join(f)).unwrap());
    store
        .publish_crl(
            publication(&crl(ROOT, CrlFields { seq: 10, ..FIELDS }, &[WIDE]), NOW + 1),
            NOW + 1,
        )
        .unwrap();
    let current = store.checkpoint().unwrap();
    witness.acknowledge(paired, &store, seed).unwrap();
    drop((store, witness));
    let witness = Witness::open(&remote.path(), public, paired).unwrap();
    let floor = verify_receipt(witness.receipt().unwrap(), &public).unwrap();
    assert_eq!(floor, current);
    for (f, bytes) in ["crl", "crl.floor"].into_iter().zip(old) {
        fs::write(cache.path().join(f), bytes).unwrap();
    }
    assert!(matches!(cache.reopen(floor), Err(Error::Rollback)));
    fs::write(remote.path().join("receipt"), empty).unwrap();
    assert!(witness.receipt().is_err());
    drop(witness);
    assert!(Witness::open(&remote.path(), public, current).is_err());
}

#[test]
fn verified_local_decision_observes_independent_revocation() {
    let temp = Temp::new();
    let store = temp.store();
    assert!(matches!(store.with_snapshot(NOW, |_| ()), Err(Error::NoPair)));
    let root = pin(ROOT);
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: root.domain,
            issuer_id: root.key.issuer_id,
            serial: Serial::new(1).unwrap(),
        },
        issuer_kid: root.key.kid,
        valid_from: 3,
        expires: 10,
        static_x25519_pub: [55; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x11; 32]),
        subject: Subject::User(Uid::new(WIDE).unwrap()),
    };
    let leaf = BundledCertificate::sign(fields, &set(&[1, IMPORT]), &[ROOT; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    let floor = store.publish_pair(signed(11, WIDE).pair(), NOW).unwrap();
    let decide = |snapshot: Snapshot<'_>| {
        assert_eq!(snapshot.floor, floor);
        let verified = credential.verify(
            &root,
            &fields.static_x25519_pub,
            snapshot.crl.fields().current_epoch,
            &snapshot.crl,
        )?;
        let groups = snapshot.policy.resolve(0, &verified).unwrap();
        assert_eq!(groups.user_name(), "wide");
        assert!(!groups.contains(root.domain, Gid(1)));
        Ok(groups.allows_import(root.domain))
    };
    assert_eq!(store.with_snapshot(NOW, decide).unwrap(), Ok(true));
    use crypto::identity::login::{ParsedLogin, SessionId};
    let block = ParsedLogin::encode(&credential, SessionId([19; 16]), root.domain, &set(&[IMPORT]))
        .unwrap();
    let live = ParsedLogin::decode(&block).unwrap().login;
    let recheck = |block: &[u8], live, peer: &[u8; 32], floor| {
        store
            .with_current(store.checkpoint().unwrap(), NOW, |view| {
                view.verify_login(block, &live, peer, floor).is_ok_and(|g| g.user_name() == "wide")
            })
            .unwrap()
    };
    let peer = fields.static_x25519_pub;
    assert!(recheck(&block, live, &peer, 3));
    assert!(!recheck(&block, live, &peer, 4));
    assert!(!recheck(&block, live, &[56; 32], 3));
    let mut another = live;
    another.sid = SessionId([20; 16]);
    assert!(!recheck(&block, another, &peer, 3));
    let expanded =
        ParsedLogin::encode(&credential, live.sid, root.domain, &set(&[1, IMPORT])).unwrap();
    assert!(!recheck(&expanded, ParsedLogin::decode(&expanded).unwrap().login, &peer, 3));
    let revoked = crl(ROOT, CrlFields { seq: 10, ..FIELDS }, &[WIDE]);
    let _compiling = store.pair.write().unwrap();
    store.publish_crl(publication(&revoked, NOW), NOW).unwrap();
    drop(_compiling);
    assert!(!recheck(&block, live, &peer, 3));
    assert_eq!(
        store.with_snapshot(NOW, decide).unwrap(),
        Err(CredentialError::RevokedUser(root.domain, Uid::new(WIDE).unwrap()))
    );
}

#[test]
fn exact_binding_independent_floors_and_equal_sequence_after_restart() {
    let temp = Temp::new();
    let store = temp.store();
    let original = signed(11, WIDE);
    store.publish_pair(original.pair(), NOW).unwrap();
    let cp = store.checkpoint().unwrap();
    drop(store);
    let store = temp.reopen(cp).unwrap();
    let changed = Signed::sign(ROOT, &USERS[..USERS.len() - 1], 11, policy(WIDE + 1), LIMITS);
    let advanced = signed(12, WIDE + 1);
    for other in [&changed, &advanced] {
        let mismatch = Pair { policy: &original.image, ..other.pair() };
        assert!(matches!(
            store.publish_pair(mismatch, NOW),
            Err(Error::Policy(membership::Error::InvalidDirectory))
        ));
    }
    assert!(matches!(store.publish_pair(changed.pair(), NOW), Err(Error::Conflict)));
    let mut altered = policy(WIDE);
    altered.providers[0].ceiling = set(&[64, IMPORT]);
    let collision = Signed::sign(ROOT, USERS, 11, altered, LIMITS);
    assert!(matches!(store.publish_pair(collision.pair(), NOW), Err(Error::Conflict)));
    for p in [signed(10, WIDE + 1), signed(12, WIDE - 1), signed(12, WIDE), signed(1, 1)] {
        assert!(store.publish_pair(p.pair(), NOW).is_err());
    }
    for (issued_epoch, min_valid_epoch) in [(8, 2), (5, 2), (7, 1)] {
        let mut p = policy(WIDE + 1);
        p.issued_epoch = issued_epoch;
        p.min_valid_epoch = min_valid_epoch;
        assert!(store.publish_pair(Signed::sign(ROOT, USERS, 11, p, LIMITS).pair(), NOW).is_err());
    }
    let mut bad = signed(12, WIDE + 1);
    bad.image[128] ^= 1;
    assert!(store.publish_pair(bad.pair(), NOW).is_err());
    bad.signature[99] ^= 1;
    assert!(matches!(store.publish_pair(bad.pair(), NOW), Err(Error::Directory(_))));
    assert_eq!(store.checkpoint().unwrap(), cp);
    store.publish_pair(original.pair(), NOW).unwrap();
    store.publish_pair(signed(11, WIDE + 1).pair(), NOW).unwrap();
    store.publish_pair(signed(u64::MAX, u64::MAX).pair(), NOW).unwrap();
    assert!(store.publish_pair(advanced.pair(), NOW).is_err());
}

#[test]
fn cache_reads_restart_and_failed_updates_cannot_refresh_an_expired_list() {
    let temp = Temp::new();
    let store = temp.store();
    store.publish_pair(signed(11, WIDE).pair(), NOW).unwrap();
    let cp = store.checkpoint().unwrap();
    drop(store);
    let store = temp.reopen(cp).unwrap();
    let late = NOW + EPOCH_SECS * MAX_CRL_AGE_EPOCHS + 1;
    assert!(store.with_crl(late - 1, |_, _| ()).is_ok());
    assert!(store.with_snapshot(late, |_| ()).is_err());
    assert!(store.publish_pair(signed(12, WIDE + 1).pair(), late).is_err());
    for fields in [
        FIELDS,
        CrlFields { seq: 8, ..FIELDS },
        CrlFields { seq: 10, current_epoch: 6, ..FIELDS },
        CrlFields { seq: 10, min_valid_epoch: 1, ..FIELDS },
    ] {
        let list = crl(ROOT, fields, &[WIDE]);
        assert!(store.publish_crl(publication(&list, late), late).is_err());
    }
    let list = crl(ROOT, FIELDS, &[]);
    for stamp in [NOW - 1, NOW, late + EPOCH_SECS + 1] {
        assert!(store.publish_crl(publication(&list, stamp), late).is_err());
    }
    let mut bad = list.clone();
    bad[120] ^= 1;
    assert!(store.publish_crl(publication(&bad, late), late).is_err());
    assert!(store.with_crl(late, |_, _| ()).is_err());
    assert_eq!(store.checkpoint().unwrap(), cp);
    store.publish_crl(publication(&list, late), late).unwrap();
    drop(store);
    let store = temp.reopen(cp).unwrap();
    assert_eq!(store.with_snapshot(late, |s| s.crl_floor.published_unix).unwrap(), late);
}

#[test]
fn trusted_rotation_resigns_pair_and_list_independently_without_reset() {
    let temp = Temp::new();
    let store = temp.store();
    store.publish_pair(signed(11, WIDE).pair(), NOW).unwrap();
    let cp = store.checkpoint().unwrap();
    drop(store);
    let old = pin(ROOT);
    let new = pin(NEXT);
    let mut collision = new;
    collision.key.kid = old.key.kid;
    for pins in [
        vec![new],
        vec![collision],
        vec![old, collision],
        vec![old, RootPin { domain: Domain([0; 16]), ..new }],
    ] {
        assert!(Store::open(temp.path(), &pins, LIMITS, cp).is_err());
    }
    let pins = [old, new];
    let store = Store::open(temp.path(), &pins, LIMITS, cp).unwrap();
    for (key, seq) in [(ROOT, 10), (NEXT, 9), (NEXT, 8)] {
        let list = crl(key, CrlFields { seq, ..FIELDS }, &[]);
        assert!(store.publish_crl(publication(&list, NOW), NOW).is_err());
    }
    let list = crl(NEXT, CrlFields { seq: u64::MAX, ..FIELDS }, &[]);
    store.publish_crl(publication(&list, NOW), NOW).unwrap();
    drop(store);
    let store = Store::open(temp.path(), &pins, LIMITS, cp).unwrap();
    assert!(store.publish_pair(signed(12, WIDE + 1).pair(), NOW).is_err());
    let next = |seq| Signed::sign(NEXT, USERS, seq, policy(WIDE + 1), LIMITS);
    assert!(matches!(store.publish_pair(next(11).pair(), NOW), Err(Error::Conflict)));
    store.publish_pair(next(12).pair(), NOW).unwrap();
    let cp = store.checkpoint().unwrap();
    drop(store);
    assert!(matches!(Store::open(temp.path(), &[new, old], LIMITS, cp), Err(Error::Pin)));
    assert!(matches!(Store::open(temp.path(), &[new], LIMITS, cp), Err(Error::Pin)));
    let store = Store::open(temp.path(), &pins, LIMITS, cp).unwrap();
    store
        .with_snapshot(NOW, |s| {
            assert_eq!(*s.directory.root(), new);
            let cert = CertificateRef {
                domain: old.domain,
                issuer_id: old.key.issuer_id,
                serial: Serial::new(WIDE).unwrap(),
            };
            assert!(s.crl.is_certificate_revoked(cert));
            assert!(!s.crl.is_certificate_revoked(CertificateRef {
                issuer_id: IssuerId::new([4; 16]).unwrap(),
                ..cert
            }));
        })
        .unwrap();
}

#[test]
fn interrupted_replacements_fence_until_verified_recovery() {
    for name in ["pair", "crl"] {
        for after_rename in [false, true] {
            let temp = Temp::new();
            let store = temp.store();
            store.publish_pair(signed(11, WIDE).pair(), NOW).unwrap();
            let cp = store.checkpoint().unwrap();
            let blocked =
                if after_rename { format!("{name}.floor.new") } else { format!("{name}.new") };
            let staging = temp.path().join(blocked);
            fs::create_dir(&staging).unwrap();
            if name == "pair" {
                assert!(matches!(
                    store.publish_pair(signed(12, WIDE + 1).pair(), NOW),
                    Err(Error::Io(_))
                ));
            } else {
                let newer = crl(ROOT, CrlFields { seq: 10, ..FIELDS }, &[WIDE]);
                assert!(matches!(
                    store.publish_crl(publication(&newer, NOW + 1), NOW + 1),
                    Err(Error::Io(_))
                ));
            }
            assert!(matches!(store.with_snapshot(NOW, |_| ()), Err(Error::Fenced)));
            assert!(matches!(store.with_crl(NOW, |_, _| ()), Err(Error::Fenced)));
            drop(store);
            fs::remove_dir(&staging).unwrap();
            fs::write(&staging, b"torn staging file").unwrap();
            let store = temp.reopen(cp).unwrap();
            let recovered = store.checkpoint().unwrap();
            assert_eq!(
                recovered.crl.fields.seq,
                if name == "crl" && after_rename { 10 } else { 9 }
            );
            assert_eq!(
                recovered.pair.unwrap().directory_sequence,
                if name == "pair" && after_rename { 12 } else { 11 }
            );
            drop(store);
            assert_eq!(temp.reopen(recovered).unwrap().checkpoint().unwrap(), recovered);
        }
    }
}

#[test]
fn partial_and_coherent_rollback_corruption_and_missing_files_fail_closed() {
    for name in ["pair", "crl"] {
        let temp = Temp::new();
        let store = temp.store();
        store.publish_pair(signed(11, WIDE).pair(), NOW).unwrap();
        let old = store.checkpoint().unwrap();
        let head = temp.path().join(name);
        let floor = temp.path().join(format!("{name}.floor"));
        let old_head = fs::read(&head).unwrap();
        let old_floor = fs::read(&floor).unwrap();
        store.publish_pair(signed(12, WIDE + 1).pair(), NOW).unwrap();
        let newer = crl(ROOT, CrlFields { seq: 10, ..FIELDS }, &[WIDE]);
        store.publish_crl(publication(&newer, NOW + 1), NOW + 1).unwrap();
        let cp = store.checkpoint().unwrap();
        drop(store);
        fs::write(&head, &old_head).unwrap();
        assert!(matches!(temp.reopen(old), Err(Error::Rollback)));
        fs::write(&floor, old_floor).unwrap();
        assert!(temp.reopen(cp).is_err());
        assert!(temp.reopen(old).is_ok()); // Only the independent floor distinguishes a coherent rollback.
        let mut corrupt = old_head;
        corrupt[40] ^= 1;
        fs::write(&head, &corrupt).unwrap();
        assert!(matches!(temp.reopen(old), Err(Error::Corrupt)));
        fs::write(&head, &corrupt[..40]).unwrap();
        assert!(temp.reopen(old).is_err());
        fs::remove_file(&floor).unwrap();
        assert!(temp.reopen(old).is_err());
    }
}

#[test]
fn exclusive_handle_detects_replaced_directory_and_changed_predecessor() {
    let temp = Temp::new();
    let store = temp.store();
    let cp = store.checkpoint().unwrap();
    assert!(matches!(temp.reopen(cp), Err(Error::Busy)));
    fs::rename(temp.path(), temp.0.join("displaced")).unwrap();
    let other = temp.store();
    assert!(matches!(store.publish_pair(signed(11, WIDE).pair(), NOW), Err(Error::Fenced)));
    fs::write(temp.path().join("pair.floor"), [0; 32]).unwrap();
    assert!(matches!(other.publish_pair(signed(11, WIDE).pair(), NOW), Err(Error::Rollback)));
    assert!(matches!(other.checkpoint(), Err(Error::Fenced)));
}

#[test]
fn concurrent_decisions_observe_whole_pairs_and_monotone_lists() {
    let temp = Temp::new();
    let store = temp.store();
    store.publish_pair(signed(1, WIDE + 1).pair(), NOW).unwrap();
    let start = std::sync::Barrier::new(4);
    thread::scope(|s| {
        s.spawn(|| {
            start.wait();
            for i in 2..=6 {
                let users = format!("{WIDE}:user{i}::\ng{IMPORT}:import::\n");
                let next = Signed::sign(ROOT, users.as_bytes(), i, policy(WIDE + i), LIMITS);
                store.publish_pair(next.pair(), NOW).unwrap();
            }
        });
        s.spawn(|| {
            start.wait();
            for i in 10..=15 {
                let next = crl(ROOT, CrlFields { seq: i, ..FIELDS }, &[i]);
                store.publish_crl(publication(&next, NOW), NOW).unwrap();
            }
        });
        for _ in 0..2 {
            s.spawn(|| {
                start.wait();
                let mut previous = (1, 9);
                for _ in 0..12 {
                    previous =
                        store
                            .with_snapshot(NOW, |view| {
                                let d = view.directory.sequence();
                                let c = view.crl.fields().seq;
                                assert!(d >= previous.0 && c >= previous.1);
                                assert_eq!(view.policy.sequence(), WIDE + d);
                                if d > 1 {
                                    assert_eq!(
                                        view.directory.user_name(Uid::new(WIDE).unwrap()).unwrap(),
                                        format!("user{d}")
                                    );
                                }
                                if c > 9 {
                                    assert!(view.crl.is_user_revoked(
                                        view.policy.domain(),
                                        Uid::new(c).unwrap()
                                    ));
                                }
                                (d, c)
                            })
                            .unwrap();
                }
            });
        }
    });
    let cp = store.checkpoint().unwrap();
    drop(store);
    assert_eq!(
        temp.reopen(cp)
            .unwrap()
            .with_snapshot(NOW, |s| (s.directory.sequence(), s.crl.fields().seq))
            .unwrap(),
        (6, 15)
    );
}

#[test]
fn exact_directory_and_policy_limits_apply_again_on_open() {
    use std::fmt::Write;
    // 65,536 user rows with no group labels fit MAX_BODY exactly (16 bytes/row),
    // while group labels are copied into the unified policy arena and a maximum
    // group directory must be rejected rather than truncated.
    let mut users = String::new();
    for i in 0..directory::MAX_ROWS {
        let uid = i + 1;
        let digits = uid.to_string().len();
        let width = 11 - digits;
        writeln!(users, "{uid}:u{uid:0width$}::").unwrap();
    }
    assert_eq!(users.len(), directory::MAX_BODY);
    let mut group_users = String::new();
    for i in 0..directory::MAX_ROWS {
        let width = 10 - i.to_string().len();
        writeln!(group_users, "g{i}:g{i:0width$}::").unwrap();
    }
    assert_eq!(group_users.len(), directory::MAX_BODY);
    let root = pin(ROOT);
    let mut unmapped = policy(WIDE);
    unmapped.mappings.clear();
    let group_sig = directory::sign(&root, 1, group_users.as_bytes(), &[ROOT; 32]).unwrap();
    let group_labels =
        VerifiedLabels::verify_users(&root, DOMAIN, &group_sig, group_users.as_bytes(), 1).unwrap();
    assert!(matches!(
        unmapped.sign(&group_labels, &[ROOT; 32], LIMITS),
        Err(membership::Error::Limit)
    ));
    let mut p = policy(WIDE);
    p.mappings.clear();
    let mut limits = PolicyLimits { image_bytes: 2 << 20, ..LIMITS };
    let signed = Signed::sign(ROOT, users.as_bytes(), 1, p, limits);
    limits.image_bytes = signed.image.len();
    limits.referenced_bytes = set(&[IMPORT]).encoded_len().unwrap() + 1;
    let temp = Temp::new();
    let list = crl(ROOT, FIELDS, &[]);
    let store = Store::create(temp.path(), root, limits, publication(&list, NOW), NOW).unwrap();
    store.publish_pair(signed.pair(), NOW).unwrap();
    let oversized = format!("{users}x");
    let too_big = Pair { users: oversized.as_bytes(), ..signed.pair() };
    assert!(matches!(
        store.publish_pair(too_big, NOW),
        Err(Error::Directory(directory::Error::Limit))
    ));
    let cp = store.checkpoint().unwrap();
    drop(store);
    for smaller in [
        PolicyLimits { image_bytes: limits.image_bytes - 1, ..limits },
        PolicyLimits { referenced_bytes: limits.referenced_bytes - 1, ..limits },
    ] {
        assert!(Store::open(temp.path(), &[root], smaller, cp).is_err());
    }
    let store = Store::open(temp.path(), &[root], limits, cp).unwrap();
    assert_eq!(store.with_snapshot(NOW, |s| s.directory.groups().len()).unwrap(), 0);
}

fn rewrite_stream_magic(file: &Path, floor_file: &Path, magic: &[u8; 8]) {
    let bytes = fs::read(file).unwrap();
    assert!(bytes.len() >= 48 + 32);
    let end = bytes.len() - 32;
    let mut out = bytes;
    out[..8].copy_from_slice(magic);
    let mut hash = crypto::mac::Blake3::new();
    hash.update(&out[..48]);
    hash.update(&out[48..end]);
    let digest = hash.finalize();
    out[end..].copy_from_slice(&digest);
    fs::write(file, out).unwrap();
    fs::write(floor_file, digest).unwrap();
}

#[test]
fn old_publication_stream_magics_are_rejected() {
    for (name, floor, old_magic) in
        [("pair", "pair.floor", *b"R9PAIR01"), ("crl", "crl.floor", *b"R9LIST01")]
    {
        let temp = Temp::new();
        let store = temp.store();
        let cp = store.checkpoint().unwrap();
        drop(store);
        let file = temp.path().join(name);
        let canonical = fs::read(&file).unwrap();
        assert_ne!(&canonical[..8], &old_magic);
        rewrite_stream_magic(&file, &temp.path().join(floor), &old_magic);
        assert!(matches!(temp.reopen(cp), Err(Error::Corrupt)));
    }

    let cache = Temp::new();
    let remote = Temp::new();
    let store = cache.store();
    let cp = store.checkpoint().unwrap();
    let seed = &[9; 32];
    let public = DalekEd25519.pubkey_from_seed(seed);
    let witness = Witness::create(&remote.path(), &store, seed).unwrap();
    drop(witness);
    drop(store);
    let receipt = remote.path().join("receipt");
    let canonical = fs::read(&receipt).unwrap();
    assert_ne!(&canonical[..8], b"R9WIT001");
    rewrite_stream_magic(&receipt, &remote.path().join("receipt.floor"), b"R9WIT001");
    assert!(matches!(Witness::open(&remote.path(), public, cp), Err(Error::Corrupt)));
}

#[test]
fn old_witness_receipt_magic_and_label_are_rejected() {
    let cache = Temp::new();
    let remote = Temp::new();
    let store = cache.store();
    let cp = store.checkpoint().unwrap();
    let seed = &[9; 32];
    let public = DalekEd25519.pubkey_from_seed(seed);
    let witness = Witness::create(&remote.path(), &store, seed).unwrap();
    let receipt = witness.receipt().unwrap().to_vec();
    assert_eq!(verify_receipt(&receipt, &public).unwrap(), cp);
    let body = RECEIPT_LEN - 64;

    let mut old_magic = receipt.clone();
    old_magic[..8].copy_from_slice(b"R9ACK002");
    let signature = DalekEd25519.sign(
        seed,
        b"r9 publication witness\0",
        &crypto::mac::blake3_hash(&old_magic[..body]),
    );
    old_magic[body..].copy_from_slice(&signature);
    assert!(matches!(verify_receipt(&old_magic, &public), Err(Error::Unwitnessed)));

    let mut old_label = receipt;
    let signature = DalekEd25519.sign(
        seed,
        b"r9 publication witness v2\0",
        &crypto::mac::blake3_hash(&old_label[..body]),
    );
    old_label[body..].copy_from_slice(&signature);
    assert!(matches!(verify_receipt(&old_label, &public), Err(Error::Unwitnessed)));
}

#[test]
fn old_pin_history_label_is_rejected() {
    let temp = Temp::new();
    let store = temp.store();
    let cp = store.checkpoint().unwrap();
    drop(store);
    let root = pin(ROOT);
    let digest_with = |label: &[u8]| {
        let mut hash = crypto::mac::Blake3::new();
        hash.update(label);
        hash.update(&root.domain.0);
        hash.update(root.key.issuer_id.as_bytes());
        hash.update(&root.key.kid.get().to_le_bytes());
        hash.update(&root.key.ed25519_pub);
        hash.finalize()
    };
    let expected = PinHistory { count: 1, digest: digest_with(b"r9 publication pins\0") };
    assert_eq!(PinHistory::of(&[root]).unwrap(), expected);
    assert_eq!(cp.pins, expected);
    let stale = Checkpoint {
        pins: PinHistory { count: 1, digest: digest_with(b"r9 publication pins v1\0") },
        ..cp
    };
    assert!(matches!(temp.reopen(stale), Err(Error::Pin)));
}

#[test]
fn maximum_signed_crl_is_durable_and_one_more_byte_is_refused() {
    // 4095 x 4096 + 4064 + 32 (empty UID frame) = 16 MiB.
    let ids: Vec<_> = (1..=2024).map(|i| i * 2).collect();
    let full = set(&ids);
    let short = set(&ids[..2008]);
    let entries: Vec<_> = (1..=MAX_CRL_ISSUERS)
        .map(|i| {
            (IssuerId::new((i as u128).to_be_bytes()).unwrap(), if i == 1 { &short } else { &full })
        })
        .collect();
    let mut list = FIELDS.sign(&pin(ROOT), &set(&[]), &entries, &[ROOT; 32]).unwrap();
    assert_eq!(list.len(), MAX_CRL_LEN);
    let temp = Temp::new();
    let store =
        Store::create(temp.path(), pin(ROOT), LIMITS, publication(&list, NOW), NOW).unwrap();
    let cp = store.checkpoint().unwrap();
    list.push(0);
    assert!(store.publish_crl(publication(&list, NOW), NOW).is_err());
    drop(store);
    let store = temp.reopen(cp).unwrap();
    store
        .with_crl(NOW, |list, _| {
            let cert = CertificateRef {
                domain: list.domain(),
                issuer_id: entries.last().unwrap().0,
                serial: Serial::new(4048).unwrap(),
            };
            assert!(list.is_certificate_revoked(cert));
            assert!(
                !list.is_certificate_revoked(CertificateRef { issuer_id: entries[0].0, ..cert })
            );
        })
        .unwrap();
}
