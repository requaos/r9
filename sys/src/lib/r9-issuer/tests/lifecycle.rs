use r9_issuer::{Binding, Checkpoint, Error, Issuer, IssuerId};
use std::fs;
use std::path::PathBuf;
use std::process::{self, Command};
use std::sync::{Barrier, Mutex, MutexGuard};
use std::thread;

const ID: IssuerId = IssuerId { domain: [1; 16], issuer_id: [2; 16] };
const A: Binding = Binding { kid: u16::MAX, public_key: [3; 32] };
const B: Binding = Binding { kid: 7, public_key: [4; 32] };
const INITIAL: Checkpoint = Checkpoint { issuer: ID, active: A, last_reserved: 0, retired: false };
static SERIAL: Mutex<()> = Mutex::new(());

struct Root(PathBuf, MutexGuard<'static, ()>);

impl Root {
    fn new(name: &str) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("issuer-{}-{name}", process::id()));
        fs::create_dir(&root).unwrap();
        Self(root, serial)
    }

    fn dir(&self) -> PathBuf {
        self.0.join(format!("{}-{}", "01".repeat(16), "02".repeat(16)))
    }

    fn register(&self) -> Issuer {
        Issuer::register(&self.0, ID, A).unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _held = &self.1;
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn certificate_reservation_checks_the_namespace_and_never_narrows_a_serial() {
    use crypto::identity::{AuthorityKey, Domain, IssuerId as StableId, KeyId};

    let root = Root::new("typed");
    let writer = root.register();
    let domain = Domain(ID.domain);
    let key = AuthorityKey {
        issuer_id: StableId::new(ID.issuer_id).unwrap(),
        kid: KeyId::new(A.kid).unwrap(),
        ed25519_pub: A.public_key,
    };
    let other = AuthorityKey { issuer_id: StableId::new([9; 16]).unwrap(), ..key };
    assert!(matches!(writer.reserve_certificate(domain, other), Err(Error::InvalidIssuer)));
    assert!(matches!(writer.reserve_certificate(Domain([9; 16]), key), Err(Error::InvalidIssuer)));
    assert_eq!(writer.checkpoint().unwrap(), INITIAL);
    writer.reserve(A, u64::from(u32::MAX)).unwrap();
    let (reference, floor) = writer.reserve_certificate(domain, key).unwrap();
    assert_eq!(reference.domain, domain);
    assert_eq!(reference.issuer_id, key.issuer_id);
    assert_eq!(reference.serial.get(), 1 << 32);
    drop(writer);
    let writer = Issuer::open(&root.0, floor).unwrap();
    writer.rotate(A, B).unwrap();
    assert!(matches!(writer.reserve_certificate(domain, key), Err(Error::Stale)));
    let next = AuthorityKey { kid: KeyId::new(B.kid).unwrap(), ed25519_pub: B.public_key, ..key };
    let (renewal, _) = writer.reserve_certificate(domain, next).unwrap();
    assert_eq!(renewal.issuer_id, reference.issuer_id);
    assert_eq!(renewal.serial.get(), reference.serial.get() + 1);
}

#[test]
fn rotation_preserves_namespace_and_fences_old_keys() {
    let root = Root::new("rotate");
    let writer = root.register();
    assert_eq!(writer.checkpoint().unwrap(), INITIAL);
    assert!(matches!(Issuer::register(&root.0, ID, B), Err(Error::AlreadyRegistered)));
    let before = writer.reserve(A, 42).unwrap();
    assert_eq!(before.serials, 1..=42);
    assert!(matches!(writer.rotate(A, Binding { kid: 0, ..B }), Err(Error::InvalidKey)));
    let after = writer.rotate(A, B).unwrap();
    assert_eq!(after, Checkpoint { active: B, ..before.checkpoint });
    assert!(matches!(writer.reserve(A, 1), Err(Error::Stale)));
    assert!(matches!(writer.rotate(A, B), Err(Error::Stale)));
    drop(writer);
    assert!(matches!(Issuer::open(&root.0, before.checkpoint), Err(Error::Stale)));
    let writer = Issuer::open(&root.0, after).unwrap();
    assert!(matches!(writer.rotate(B, Binding { kid: A.kid, ..B }), Err(Error::KeyInUse)));
    assert!(matches!(writer.reserve(Binding { kid: B.kid, ..A }, 1), Err(Error::Stale)));
    assert_eq!(writer.reserve(B, 2).unwrap().serials, 43..=44);
    writer.retire(B).unwrap();
    assert!(matches!(writer.reserve(B, 1), Err(Error::Retired)));
    drop(writer);
    assert!(matches!(Issuer::open(&root.0, after), Err(Error::Retired)));
    assert!(matches!(Issuer::register(&root.0, ID, B), Err(Error::AlreadyRegistered)));
    let record = Issuer::inspect(&root.0, ID).unwrap();
    assert!(record.checkpoint().retired);
    assert_eq!(record.bindings(), &[A, B]);
    assert_eq!(record.checkpoint().last_reserved, 44);
}

#[test]
fn full_width_boundaries_survive_restart_and_overflow() {
    let root = Root::new("bounds");
    let mut writer = root.register();
    assert!(matches!(writer.reserve(A, 0), Err(Error::EmptyRange)));
    let mut last = 0;
    for end in
        [1, 1 << 31, (1 << 32) - 1, 1 << 32, (1 << 32) + 1, (1 << 53) + 1, 1 << 63, u64::MAX - 1]
    {
        let result = writer.reserve(A, end - last).unwrap();
        assert_eq!(result.serials, last + 1..=end);
        drop(writer);
        writer = Issuer::open(&root.0, result.checkpoint).unwrap();
        last = end;
    }
    assert!(matches!(writer.reserve(A, 2), Err(Error::SerialExhausted)));
    assert_eq!(writer.reserve(A, 1).unwrap().serials, u64::MAX..=u64::MAX);
    let checkpoint = writer.rotate(A, B).unwrap();
    drop(writer);
    let writer = Issuer::open(&root.0, checkpoint).unwrap();
    assert!(matches!(writer.reserve(B, 1), Err(Error::SerialExhausted)));
    assert_eq!(writer.checkpoint().unwrap().last_reserved, u64::MAX);
}

#[test]
fn registration_and_allocation_use_both_full_ids() {
    let root = Root::new("isolation");
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Io(_))));
    assert!(matches!(
        Issuer::register(&root.0, IssuerId { issuer_id: [0; 16], ..ID }, A),
        Err(Error::InvalidIssuer)
    ));
    assert!(matches!(
        Issuer::register(&root.0, ID, Binding { kid: 0, ..A }),
        Err(Error::InvalidKey)
    ));
    let mut sibling = ID;
    sibling.issuer_id[15] ^= 1;
    let mut foreign = ID;
    foreign.domain[15] ^= 1;
    let writer = root.register();
    let second = Issuer::register(&root.0, sibling, A).unwrap();
    let third = Issuer::register(&root.0, foreign, A).unwrap();
    for issuer in [&writer, &second, &third] {
        assert_eq!(issuer.reserve(A, 42).unwrap().serials, 1..=42);
    }
    writer.rotate(A, B).unwrap();
    assert_eq!(writer.reserve(B, 8).unwrap().serials, 43..=50);
    assert_eq!(second.reserve(A, 1).unwrap().serials, 43..=43);
    assert_eq!(third.reserve(A, 2).unwrap().serials, 43..=44);
    drop(writer);
    let other = root.0.join(format!("{}-{}03", "01".repeat(16), "02".repeat(15)));
    fs::copy(other.join("ledger"), root.dir().join("ledger")).unwrap();
    assert!(matches!(Issuer::inspect(&root.0, ID), Err(Error::Corrupt)));
}

#[test]
fn concurrent_requests_are_disjoint_and_durable() {
    let root = Root::new("threads");
    let writer = root.register();
    let start = Barrier::new(8);
    let mut ranges = thread::scope(|s| {
        let mut threads = Vec::new();
        for count in 1..=8 {
            let (start, writer) = (&start, &writer);
            threads.push(s.spawn(move || {
                start.wait();
                let reserved = writer.reserve(A, count).unwrap();
                assert_eq!(*reserved.serials.end(), reserved.checkpoint.last_reserved);
                assert_eq!(reserved.serials.end() - reserved.serials.start() + 1, count);
                reserved.serials
            }));
        }
        threads.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    ranges.sort_by_key(|range| *range.start());
    assert!(ranges.into_iter().flatten().eq(1..=36));
    drop(writer);
    assert_eq!(Issuer::open(&root.0, INITIAL).unwrap().reserve(A, 1).unwrap().serials, 37..=37);
}

#[test]
fn process_fence_and_abrupt_exit() {
    if let Some(root) = std::env::var_os("R9_ISSUER_TEST_ROOT") {
        let writer = Issuer::open(root, INITIAL);
        if std::env::var_os("R9_ISSUER_EXPECT_BUSY").is_some() {
            assert!(matches!(writer, Err(Error::Busy)));
        } else {
            let writer = writer.unwrap();
            assert_eq!(writer.reserve(A, 9).unwrap().serials, 2..=10);
            process::exit(0);
        }
        return;
    }
    let root = Root::new("process");
    let writer = root.register();
    writer.reserve(A, 1).unwrap();
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Busy)));
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "process_fence_and_abrupt_exit"]).env("R9_ISSUER_TEST_ROOT", &root.0);
    assert!(child.env("R9_ISSUER_EXPECT_BUSY", "1").status().unwrap().success());
    drop(writer);
    assert!(child.env_remove("R9_ISSUER_EXPECT_BUSY").status().unwrap().success());
    let recovered = Issuer::open(&root.0, INITIAL).unwrap();
    assert_eq!(recovered.reserve(A, 1).unwrap().serials, 11..=11);
}

#[test]
fn missing_or_corrupt_files_never_bootstrap() {
    let root = Root::new("missing");
    drop(root.register());
    for name in ["ledger", "floor"] {
        let path = root.dir().join(name);
        let original = fs::read(&path).unwrap();
        let mut altered = original.clone();
        altered[40] ^= 1;
        for bad in [vec![], b"123".to_vec(), altered, [&original[..], &[0]].concat()] {
            fs::write(&path, bad).unwrap();
            assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Corrupt)));
        }
        fs::remove_file(&path).unwrap();
        assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Io(_))));
        assert!(matches!(Issuer::register(&root.0, ID, A), Err(Error::AlreadyRegistered)));
        fs::write(path, original).unwrap();
    }
}

#[test]
fn rollback_is_checked_against_memory_local_floor_and_external_checkpoint() {
    let root = Root::new("rollback");
    let writer = root.register();
    let ledger = root.dir().join("ledger");
    let old = fs::read(&ledger).unwrap();
    let latest = writer.reserve(A, 22).unwrap().checkpoint;
    fs::write(&ledger, &old).unwrap();
    assert!(matches!(writer.reserve(A, 1), Err(Error::Stale)));
    assert!(matches!(writer.reserve(A, 1), Err(Error::Fenced)));
    drop(writer);
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Stale)));
    fs::write(root.dir().join("floor"), old).unwrap();
    assert!(matches!(Issuer::open(&root.0, latest), Err(Error::Stale)));
}

#[test]
fn old_magic_and_nonzero_reserved_are_rejected() {
    use crypto::mac::blake3_hash;

    fn reseal(bytes: &mut Vec<u8>) {
        let end = bytes.len() - 32;
        let digest = blake3_hash(&bytes[..end]);
        bytes[end..].copy_from_slice(&digest);
    }

    let root = Root::new("reject");
    drop(root.register());
    let ledger = root.dir().join("ledger");
    let floor = root.dir().join("floor");
    let original = fs::read(&ledger).unwrap();
    assert_eq!(&original[..8], b"R9ISSU\0\0");

    let mut old_magic = original.clone();
    old_magic[..8].copy_from_slice(b"R9ISSU01");
    reseal(&mut old_magic);
    fs::write(&ledger, &old_magic).unwrap();
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Corrupt)));
    fs::write(&ledger, &original).unwrap();

    let mut reserved = original.clone();
    reserved[51] = 1;
    reseal(&mut reserved);
    fs::write(&floor, &reserved).unwrap();
    assert!(matches!(Issuer::inspect(&root.0, ID), Err(Error::Corrupt)));
    fs::write(&floor, &original).unwrap();
    assert_eq!(Issuer::open(&root.0, INITIAL).unwrap().checkpoint().unwrap(), INITIAL);
}

#[test]
fn retirement_checkpoint_blocks_restored_active_ledger() {
    let root = Root::new("retirement");
    let writer = root.register();
    let snapshot = fs::read(root.dir().join("ledger")).unwrap();
    let retired = writer.retire(A).unwrap();
    drop(writer);
    for name in ["ledger", "floor"] {
        fs::write(root.dir().join(name), &snapshot).unwrap();
    }
    assert!(matches!(Issuer::open(&root.0, retired), Err(Error::Retired)));
}

#[test]
fn failed_publication_fences_and_recovers_only_durable_progress() {
    let root = Root::new("faults");
    let writer = root.register();
    let stage = root.dir().join("ledger.new");
    fs::create_dir(&stage).unwrap();
    assert!(matches!(writer.reserve(A, 100), Err(Error::Io(_))));
    assert!(matches!(writer.checkpoint(), Err(Error::Fenced)));
    drop(writer);
    fs::remove_dir(&stage).unwrap();
    fs::write(stage, b"abandoned staging file").unwrap();
    let writer = Issuer::open(&root.0, INITIAL).unwrap();
    assert_eq!(writer.reserve(A, 2).unwrap().serials, 1..=2);

    let stage = root.dir().join("floor.new");
    fs::create_dir(&stage).unwrap();
    assert!(matches!(writer.reserve(A, 10), Err(Error::Io(_))));
    assert!(matches!(writer.rotate(A, B), Err(Error::Fenced)));
    drop(writer);
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Io(_))));
    fs::remove_dir(&stage).unwrap();
    let writer = Issuer::open(&root.0, INITIAL).unwrap();
    assert_eq!(writer.reserve(A, 1).unwrap().serials, 13..=13);

    fs::create_dir(&stage).unwrap();
    assert!(matches!(writer.rotate(A, B), Err(Error::Io(_))));
    drop(writer);
    fs::remove_dir(stage).unwrap();
    assert!(matches!(Issuer::open(&root.0, INITIAL), Err(Error::Stale)));
    let updated = Checkpoint { active: B, last_reserved: 13, ..INITIAL };
    let writer = Issuer::open(&root.0, updated).unwrap();
    assert_eq!(writer.reserve(B, 1).unwrap().serials, 14..=14);
}
