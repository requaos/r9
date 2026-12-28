//! Canonical LiveCrl tests: exact `R9CRL\0\0\0` verification, freshness,
//! refreshes, full-reference/named-UID revocation and sealed-stream guards.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crypto::identity::{CertificateRef, CrlFields, Domain, IssuerId, Serial, Uid};
use ds::idset64::IdSet64;

use super::crl::*;
use super::tests::{DOM, authority_key, pin};
use super::*;

pub(crate) fn crl_bytes(seq: u64, epoch: u16, refs: &[CertificateRef], uids: &[u64]) -> Vec<u8> {
    let root = pin();
    let mut by_issuer = std::collections::BTreeMap::<IssuerId, Vec<u64>>::new();
    for reference in refs {
        by_issuer.entry(reference.issuer_id).or_default().push(reference.serial.get());
    }
    let mut owners = Vec::new();
    let mut sets = Vec::new();
    for (issuer, mut serials) in by_issuer {
        serials.sort_unstable();
        serials.dedup();
        owners.push(issuer);
        sets.push(IdSet64::from_sorted_unique(&serials).unwrap());
    }
    let issuers: Vec<_> = owners.iter().copied().zip(sets.iter()).collect();
    let uids = IdSet64::from_sorted_unique(uids).unwrap();
    CrlFields { seq, current_epoch: epoch, min_valid_epoch: 1 }
        .sign(&root, &uids, &issuers, &[0x11; 32])
        .unwrap()
}

pub(crate) fn scratch(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "meshsession-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Fixture {
    path: PathBuf,
    now: Arc<AtomicU64>,
}

impl Fixture {
    fn new(seq: u64, epoch: u16, refs: &[CertificateRef], uids: &[u64]) -> Fixture {
        let path = scratch("crl").join("revoked.roar");
        let now = Arc::new(AtomicU64::new(wall_clock()));
        let bytes = crl_bytes(seq, epoch, refs, uids);
        std::fs::write(&path, bytes).unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_secs(now.load(Ordering::SeqCst));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        Fixture { path, now }
    }

    fn live(&self) -> Arc<LiveCrl> {
        let now = Arc::clone(&self.now);
        Arc::new(LiveCrl::with_clock(
            &self.path,
            DOM,
            pin(),
            Box::new(move || now.load(Ordering::SeqCst)),
        ))
    }

    fn publish(&self, seq: u64, epoch: u16, refs: &[CertificateRef], uids: &[u64]) {
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, crl_bytes(seq, epoch, refs, uids)).unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_secs(self.now.load(Ordering::SeqCst));
        std::fs::File::options().write(true).open(&tmp).unwrap().set_modified(at).unwrap();
        std::fs::rename(&tmp, &self.path).unwrap();
    }

    fn days_later(&self, days: u64) {
        self.now.fetch_add(days * EPOCH_SECS, Ordering::SeqCst);
    }
}

fn leaf_ref(serial: u64) -> CertificateRef {
    CertificateRef {
        domain: Domain::from_name(DOM),
        issuer_id: authority_key().issuer_id,
        serial: Serial::new(serial).unwrap(),
    }
}

fn identity_for(serial: u64, uid: u64) -> MeshIdentity {
    identity_with(leaf_ref(serial), None, Some(Uid::new(uid).unwrap()))
}

fn identity_with(
    leaf: CertificateRef,
    parent: Option<CertificateRef>,
    uid: Option<Uid>,
) -> MeshIdentity {
    let domain = Domain::from_name(DOM);
    MeshIdentity {
        uname: String::new(),
        domain,
        leaf,
        parent,
        uid,
        principal: uid.map_or(Principal::Anonymous, |uid| Principal::User(domain, uid)),
        effective: IdSet64::new(),
        server_epoch: 0,
        cap_token: [0; 32],
        peer_node_id: [0; 16],
        cap: String::new(),
        groups: String::new(),
    }
}

#[test]
fn the_freshness_rule() {
    let s = |epoch, published_unix| CrlStamp { seq: 1, epoch, published_unix };
    let now = 100 * EPOCH_SECS;
    assert!(crl_freshness(None, 0, now).unwrap_err().contains("no verified"));
    assert!(crl_freshness(Some(&s(0, now)), 0, now).unwrap_err().contains("no epoch"));
    assert!(crl_freshness(Some(&s(4, now)), 5, now).unwrap_err().contains("behind"));
    assert!(
        crl_freshness(Some(&s(5, now + 2 * EPOCH_SECS)), 5, now).unwrap_err().contains("future")
    );
    assert!(
        crl_freshness(Some(&s(5, now - 3 * EPOCH_SECS)), 5, now).unwrap_err().contains("refresh")
    );
    assert_eq!(crl_freshness(Some(&s(5, now - EPOCH_SECS)), 5, now), Ok(()));
    assert_eq!(crl_freshness(Some(&s(6, now)), 5, now), Ok(()), "a newer epoch is fresh");
}

#[test]
fn a_live_crl_loads_refreshes_and_refuses_rollback() {
    let fx = Fixture::new(2, 10, &[], &[]);
    let crl = fx.live();
    assert_eq!(crl.stamp().map(|s| (s.seq, s.epoch)), Some((2, 10)));
    assert!(crl.fresh().is_ok());
    assert!(!crl.revokes_reference(leaf_ref(9)));
    assert_eq!(crl.refresh(), Ok(false), "unchanged");

    fx.publish(3, 11, &[leaf_ref(9)], &[]);
    assert_eq!(crl.refresh(), Ok(true));
    assert!(crl.revokes_reference(leaf_ref(9)));
    assert_eq!(crl.generation(), 2);

    fx.publish(2, 12, &[], &[]);
    assert!(crl.refresh().unwrap_err().contains("SequenceRollback"), "an older seq");
    assert!(crl.revokes_reference(leaf_ref(9)), "the last good view stays");
    fx.publish(4, 10, &[], &[]);
    assert!(crl.refresh().unwrap_err().contains("behind"), "an older epoch");
    assert!(crl.revokes_reference(leaf_ref(9)));

    let missing = LiveCrl::open(fx.path.with_extension("none"), DOM, pin());
    assert!(missing.admit_new().unwrap_err().contains("no verified"));
    let ctl = format!(
        "key proto=mesh_id dom={DOM} role=server !priv?\nkey proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={} issuer={}\n",
        hex(&authority_key().ed25519_pub),
        authority_key().issuer_id
    );
    let found = root_pin_from_ctl(&ctl, DOM).expect("the ca line");
    assert_eq!(found, pin());
    assert!(root_pin_from_ctl(&ctl, "other.dom").is_none());
    let missing_issuer = format!(
        "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}\n",
        hex(&authority_key().ed25519_pub)
    );
    assert!(root_pin_from_ctl(&missing_issuer, DOM).is_none(), "issuer= is required");
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn for_domain_reads_the_crl_factotum_names() {
    let fx = Fixture::new(4, 2, &[leaf_ref(9)], &[]);
    let ctl_path = fx.path.with_extension("ctl");
    let ctl = format!(
        "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={} issuer={}\n\
         key proto=mesh_crl dom=other.dom path=/elsewhere\n\
         key proto=mesh_crl dom={DOM} path={}\n",
        hex(&authority_key().ed25519_pub),
        authority_key().issuer_id,
        fx.path.display()
    );
    std::fs::write(&ctl_path, &ctl).unwrap();
    assert_eq!(crl_path_from_ctl(&ctl, DOM).as_deref(), fx.path.to_str());
    assert_eq!(crl_path_from_ctl(&ctl, "other.dom").as_deref(), Some("/elsewhere"));
    assert_eq!(crl_path_from_ctl("key proto=mesh_ca dom=x pub=00\n", "x"), None);
    let crl = LiveCrl::for_domain(DOM, ctl_path.to_str().unwrap()).unwrap();
    assert_eq!(crl.path(), fx.path.as_path());
    assert!(crl.revokes_reference(leaf_ref(9)));
    let _ = std::fs::remove_file(ctl_path);
}

#[test]
fn stale_and_refreshed_crl_rule_admits_new_sessions() {
    let fx = Fixture::new(1, 10, &[], &[]);
    let crl = fx.live();
    fx.days_later(3);
    let err = crl.admit_new().expect_err("stale");
    assert!(err.contains("refreshed") || err.contains("refusing new sessions"), "{err}");
    fx.publish(2, 13, &[], &[]);
    assert!(crl.admit_new().is_ok());
}

#[test]
fn the_same_crl_rewritten_by_crlsync_is_dated_again() {
    let fx = Fixture::new(1, 10, &[], &[]);
    let crl = fx.live();
    assert!(crl.fresh().is_ok());
    fx.days_later(3);
    assert!(crl.admit_new().is_err(), "three days without confirmation is stale");
    fx.publish(1, 10, &[], &[]);
    assert!(crl.admit_new().is_ok());
    assert_eq!(crl.stamp().map(|s| s.seq), Some(1));
}

#[test]
fn revocation_matches_full_reference_parent_and_named_uid() {
    let leaf = leaf_ref(9);
    let parent = CertificateRef {
        serial: Serial::new(501).unwrap(),
        issuer_id: IssuerId::new([0x22; 16]).unwrap(),
        ..leaf
    };
    let same_serial_other_issuer = CertificateRef {
        issuer_id: IssuerId::new([0x33; 16]).unwrap(),
        ..leaf
    };
    let fx = Fixture::new(1, 10, &[leaf], &[1001]);
    let crl = fx.live();
    assert!(crl.revokes_reference(leaf));
    assert!(!crl.revokes_reference(parent));
    assert!(!crl.revokes_reference(same_serial_other_issuer));
    assert!(crl.revokes_user(Domain::from_name(DOM), Uid::new(1001).unwrap()));
    assert!(crl.revokes(&identity_for(9, 1)));
    let parent_fx = Fixture::new(1, 10, &[parent], &[]);
    let parent_id = identity_with(
        CertificateRef { serial: Serial::new(701).unwrap(), ..leaf },
        Some(parent),
        None,
    );
    assert!(parent_fx.live().revokes(&parent_id));
}

#[test]
fn sealed_stream_guard_refuses_after_revocation() {
    let leaf = leaf_ref(9);
    let fx = Fixture::new(1, 10, &[], &[]);
    let crl = fx.live();
    let identity = identity_for(9, 1001);
    let guard = revocation_guard(Arc::clone(&crl), &identity);
    let (cs, ss) = std::os::unix::net::UnixStream::pair().unwrap();
    let h0 = [0x55; 32];
    let secret = [0x44; 32];
    let client = MeshSession::new(Role::Client, identity.clone(), 65_536, h0, secret);
    let server = MeshSession::new(Role::Server, identity.clone(), 65_536, h0, secret);
    let (mut _cr, mut cw) = client.sealed(cs.try_clone().unwrap(), cs).split();
    let (mut sr, mut sw) = server.sealed(ss.try_clone().unwrap(), ss).guarded(guard).split();

    let hung = Arc::new(AtomicBool::new(false));
    let note = Arc::new(Mutex::new(Vec::<String>::new()));
    let (h, n) = (Arc::clone(&hung), Arc::clone(&note));
    let watch = watch(Arc::clone(&crl), identity, Duration::from_millis(10), move || {
        n.lock().unwrap().push("hangup".into());
        h.store(true, Ordering::SeqCst);
    });

    cw.write_all(b"before").unwrap();
    let mut buf = [0u8; 16];
    assert_eq!(sr.read(&mut buf).unwrap(), 6, "live before the revocation");
    fx.publish(2, 10, &[leaf], &[]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !hung.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(hung.load(Ordering::SeqCst), "the watch saw the revocation");
    assert_eq!(*note.lock().unwrap(), ["hangup"]);
    assert!(watch.stop(), "the watch reports the revocation");
    cw.write_all(b"after").unwrap();
    let err = sr.read(&mut buf).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "the frame is not delivered");
    assert!(sr.read(&mut buf).is_err(), "the server half stays closed");
    let err = sw.write_all(b"reply").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "the guard refuses");
}
