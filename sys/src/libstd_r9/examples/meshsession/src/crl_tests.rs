//! The live CRL: the freshness rule, refreshes, new sessions refused while
//! it is stale, and a running sealed stream hung up on revocation.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crypto::cert::{
    CrlChecker, DalekEd25519, Ed25519Signer, InlineAuthorityDir, RoaringSet, SignedCrlHeader,
    hash_auth_domain,
};

use super::crl::*;
use super::tests::{AUTHORITY_SEED, DOM, client_core, run_with_crl, sealed_pair_of, server_core};
use super::*;

pub(crate) fn authority() -> InlineAuthorityDir {
    InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&AUTHORITY_SEED),
        delegated: None,
    }
}

pub(crate) fn crl_bytes(seq: u64, epoch: u16, serials: &[u32]) -> Vec<u8> {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &AUTHORITY_SEED,
        1,
        seq,
        0,
        epoch,
        &hash_auth_domain(DOM),
        &s,
        &u,
    );
    let mut out = h.to_bytes().to_vec();
    out.extend_from_slice(&s);
    out.extend_from_slice(&u);
    out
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

/// A CRL file and a clock the test moves.
struct Fixture {
    path: PathBuf,
    now: Arc<AtomicU64>,
}

impl Fixture {
    fn new(seq: u64, epoch: u16, serials: &[u32]) -> Fixture {
        let path = scratch("crl").join("revoked.roar");
        std::fs::write(&path, crl_bytes(seq, epoch, serials)).unwrap();
        Fixture { path, now: Arc::new(AtomicU64::new(wall_clock())) }
    }

    fn live(&self) -> Arc<LiveCrl> {
        let now = Arc::clone(&self.now);
        Arc::new(LiveCrl::with_clock(
            &self.path,
            DOM,
            authority(),
            Box::new(move || now.load(Ordering::SeqCst)),
        ))
    }

    fn publish(&self, seq: u64, epoch: u16, serials: &[u32]) {
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, crl_bytes(seq, epoch, serials)).unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_secs(self.now.load(Ordering::SeqCst));
        std::fs::File::options().write(true).open(&tmp).unwrap().set_modified(at).unwrap();
        std::fs::rename(&tmp, &self.path).unwrap();
    }

    fn days_later(&self, days: u64) {
        self.now.fetch_add(days * EPOCH_SECS, Ordering::SeqCst);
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
    let fx = Fixture::new(2, 10, &[]);
    let crl = fx.live();
    assert_eq!(crl.stamp().map(|s| (s.seq, s.epoch)), Some((2, 10)));
    assert!(crl.fresh().is_ok());
    assert!(!crl.is_serial_revoked(9));
    assert_eq!(crl.refresh(), Ok(false), "unchanged");

    fx.publish(3, 11, &[9]);
    assert_eq!(crl.refresh(), Ok(true));
    assert!(crl.is_serial_revoked(9));
    assert_eq!(crl.generation(), 2);

    fx.publish(2, 12, &[]);
    assert!(crl.refresh().unwrap_err().contains("CrlStaleSequence"), "an older seq");
    assert!(crl.is_serial_revoked(9), "the last good view stays");
    fx.publish(4, 10, &[]);
    assert!(crl.refresh().unwrap_err().contains("behind"), "an older epoch");
    assert!(crl.is_serial_revoked(9));

    let missing = LiveCrl::open(fx.path.with_extension("none"), DOM, authority());
    assert!(missing.admit_new().unwrap_err().contains("no verified"));
    let ctl = format!(
        "key proto=mesh_id dom={DOM} role=server !priv?\nkey proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}\n",
        authority().root_ed25519_pub.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let found = authority_from_ctl(&ctl, DOM).expect("the ca line");
    assert_eq!(found.root_ed25519_pub, authority().root_ed25519_pub);
    assert!(authority_from_ctl(&ctl, "other.dom").is_none());
}

#[test]
fn for_domain_reads_the_crl_factotum_names() {
    let fx = Fixture::new(4, 2, &[9]);
    let ctl_path = fx.path.with_extension("ctl");
    let pubhex: String = authority().root_ed25519_pub.iter().map(|b| format!("{b:02x}")).collect();
    let ctl = format!(
        "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={pubhex}\n\
         key proto=mesh_crl dom=other.dom path=/elsewhere\n\
         key proto=mesh_crl dom={DOM} path={}\n",
        fx.path.display()
    );
    std::fs::write(&ctl_path, &ctl).unwrap();
    assert_eq!(crl_path_from_ctl(&ctl, DOM).as_deref(), fx.path.to_str());
    assert_eq!(crl_path_from_ctl(&ctl, "other.dom").as_deref(), Some("/elsewhere"));
    assert_eq!(crl_path_from_ctl("key proto=mesh_ca dom=x pub=00\n", "x"), None);
    let crl = LiveCrl::for_domain(DOM, ctl_path.to_str().unwrap()).unwrap();
    assert_eq!(crl.path(), fx.path.as_path());
    assert!(crl.is_serial_revoked(9));
    let _ = std::fs::remove_file(ctl_path);
}

#[test]
fn a_stale_crl_refuses_a_new_session_and_a_refreshed_one_accepts() {
    let fx = Fixture::new(1, 10, &[]);
    let crl = fx.live();
    fx.days_later(3);
    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, _, _) = run_with_crl(
            framing,
            client_core(DOM, 3),
            DOM,
            server_core(None),
            "rexexec",
            0,
            "",
            false,
            Some(Arc::clone(&crl)),
        );
        let err = s.err().expect("refused while stale");
        assert!(err.contains("refusing new sessions until it is refreshed"), "{framing:?}: {err}");
        assert!(c.err().expect("the client is told").contains("refreshed"), "{framing:?}");
    }

    fx.publish(2, 13, &[]);
    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, _, _) = run_with_crl(
            framing,
            client_core(DOM, 3),
            DOM,
            server_core(None),
            "rexexec",
            0,
            "",
            false,
            Some(Arc::clone(&crl)),
        );
        assert!(s.is_ok() && c.is_ok(), "{framing:?}: refreshed, accepted");
    }
}

#[test]
fn the_same_crl_rewritten_by_crlsync_is_dated_again() {
    let fx = Fixture::new(1, 10, &[]);
    let crl = fx.live();
    assert_eq!(crl.fresh(), Ok(()));
    fx.days_later(3);
    assert!(crl.admit_new().is_err(), "three days without confirmation is stale");
    // auth/crlsync rewrites the identical bytes after a verified fetch.
    fx.publish(1, 10, &[]);
    assert_eq!(crl.admit_new(), Ok(()));
    assert_eq!(crl.stamp().map(|s| s.seq), Some(1));
}

#[test]
fn a_serial_the_live_crl_revokes_gets_no_session() {
    let fx = Fixture::new(1, 10, &[9]);
    let (c, s, _, _) = run_with_crl(
        Framing::Raw,
        client_core(DOM, 3),
        DOM,
        server_core(None),
        "rexexec",
        0,
        "",
        false,
        Some(fx.live()),
    );
    assert!(s.err().unwrap().contains("serial 9 is revoked"));
    assert!(c.is_err());
}

#[test]
fn revoking_the_peer_mid_session_hangs_up_the_sealed_stream() {
    let fx = Fixture::new(1, 10, &[]);
    let crl = fx.live();
    let (c, s, cs, ss, id) = {
        let (c, s, cs, ss) = run_with_crl(
            Framing::Raw,
            client_core(DOM, 3),
            DOM,
            server_core(None),
            "rexexec",
            0,
            "",
            false,
            Some(Arc::clone(&crl)),
        );
        let s = s.expect("admitted");
        let id = s.identity.clone();
        (c.expect("client"), s, cs, ss, id)
    };
    let (client, server) = sealed_pair_of(c, s, cs, ss);
    let server = server.guarded(revocation_guard(Arc::clone(&crl), &id));
    let (mut sr, mut sw) = server.split();
    let (_cr, mut cw) = client.split();

    let hung = Arc::new(AtomicBool::new(false));
    let note = Arc::new(Mutex::new(Vec::<String>::new()));
    let (h, n) = (Arc::clone(&hung), Arc::clone(&note));
    let w = watch(Arc::clone(&crl), id, Duration::from_millis(10), move || {
        n.lock().unwrap().push("hangup".into());
        h.store(true, Ordering::SeqCst);
    });

    cw.write_all(b"before").unwrap();
    let mut buf = [0u8; 16];
    assert_eq!(sr.read(&mut buf).unwrap(), 6, "live before the revocation");

    fx.publish(2, 10, &[9]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !hung.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(hung.load(Ordering::SeqCst), "the watch saw the revocation");
    assert_eq!(*note.lock().unwrap(), ["hangup"]);
    assert!(w.stop(), "the watch reports the revocation");
    cw.write_all(b"after").unwrap();
    let err = sr.read(&mut buf).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "the frame is not delivered");
    assert!(sr.read(&mut buf).is_err(), "the server half stays closed");
    let err = sw.write_all(b"reply").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "the guard refuses");
}
