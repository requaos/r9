use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crypto::crl::{CrlStamp, EPOCH_SECS, MAX_CRL_AGE_EPOCHS, freshness};
use crypto::identity::{AuthorityKey, CrlFields, Domain as MeshDomain, IssuerId, KeyId, RootPin};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;

use super::*;

const SEED: [u8; 32] = [0x11; 32];
const OTHER_SEED: [u8; 32] = [0x22; 32];
const ISSUER: [u8; 16] = [0x42; 16];
const OTHER_ISSUER: [u8; 16] = [0x43; 16];
const DOM: &str = "example.dom";
const OTHER_DOM: &str = "other.dom";
const NOW: u64 = 1_800_000_000;

fn key(issuer: [u8; 16], kid: u16, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new(issuer).unwrap(),
        kid: KeyId::new(kid).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: MeshDomain::from_name(DOM), key: key(ISSUER, 1, &SEED) }
}

fn fields(seq: u64, epoch: u16) -> CrlFields {
    CrlFields { seq, min_valid_epoch: 1, current_epoch: epoch }
}

fn signed_crl(
    pin: &RootPin,
    seed: &[u8; 32],
    fields: CrlFields,
    serials: &[u64],
    uids: &[u64],
) -> Vec<u8> {
    let uid_set = IdSet64::from_sorted_unique(uids).unwrap();
    let serial_set = IdSet64::from_sorted_unique(serials).unwrap();
    let entries =
        if serials.is_empty() { Vec::new() } else { vec![(pin.key.issuer_id, &serial_set)] };
    fields.sign(pin, &uid_set, &entries, seed).unwrap()
}

fn crl(seq: u64, epoch: u16, serials: &[u64]) -> Vec<u8> {
    signed_crl(&root(), &SEED, fields(seq, epoch), serials, &[])
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crlsync-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("authdom").join(DOM)).unwrap();
    dir
}

fn domain(dir: &Path) -> Domain {
    Domain::parse(&format!("{DOM}={}", dir.join("authdom").join(DOM).display()), &dir.join("dom"))
        .unwrap()
}

fn publish_at(dir: &Path, raw: &[u8], published_unix: u64) {
    let path = dir.join("authdom").join(DOM).join(CRL_FILE);
    fs::write(&path, raw).unwrap();
    set_mtime(&path, published_unix);
}

fn publish(dir: &Path, raw: &[u8]) {
    publish_at(dir, raw, NOW);
}

fn set_mtime(path: &Path, secs: u64) {
    let when = UNIX_EPOCH + Duration::from_secs(secs);
    fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
}

fn mtime(path: &Path) -> u64 {
    fs::metadata(path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn domains_parse_with_the_authority_export_as_the_default_source() {
    let d = Domain::parse("r9", Path::new("/n/dom")).unwrap();
    assert_eq!(d.src_file(), PathBuf::from("/n/authdom/r9/revoked.roar"));
    assert_eq!(d.dst_file(), PathBuf::from("/n/dom/r9/revoked.roar"));
    let d = Domain::parse("r9=/adm/mesh", Path::new("/n/dom")).unwrap();
    assert_eq!(d.src_file(), PathBuf::from("/adm/mesh/revoked.roar"));
    assert!(Domain::parse("=x", Path::new("/n/dom")).is_err());
    assert!(Domain::parse("a/b", Path::new("/n/dom")).is_err());
}

#[test]
fn canonical_root_pin_requires_domain_issuer_kid_and_key() {
    let pubkey = hex(&DalekEd25519.pubkey_from_seed(&SEED));
    let issuer = hex(&ISSUER);
    let line = format!(
        "key proto=mesh_ca dom={DOM} issuer={issuer} kid=1 epoch=1 pub={pubkey}\n\
         key proto=mesh_users dom={DOM} path=/adm/mesh/users\n"
    );
    assert_eq!(root_pin_from_ctl(&line, DOM), Ok(root()));
    assert!(
        root_pin_from_ctl(&format!("key proto=mesh_ca dom={DOM} kid=1 pub={pubkey}\n"), DOM)
            .unwrap_err()
            .contains("issuer=")
    );
    assert!(
        root_pin_from_ctl(
            &format!(
                "key proto=mesh_ca dom={DOM} kid=1 pub={pubkey}\n\
                 key proto=mesh_ca dom={DOM} issuer={issuer} kid=1 pub={pubkey}\n"
            ),
            DOM
        )
        .is_err()
    );
    let duplicate = format!(
        "key proto=mesh_ca dom={DOM} issuer={issuer} kid=1 pub={pubkey}\n\
         key proto=mesh_ca dom={DOM} issuer={issuer} kid=2 pub={pubkey}\n"
    );
    assert!(root_pin_from_ctl(&duplicate, DOM).unwrap_err().contains("multiple"));
    assert!(
        root_pin_from_ctl(
            &format!("key proto=mesh_ca dom={DOM} issuer={} kid=1 pub={pubkey}", "0".repeat(32)),
            DOM
        )
        .is_err()
    );
    assert!(
        root_pin_from_ctl(
            &format!("key proto=mesh_ca dom={DOM} issuer={issuer} kid=0 pub={pubkey}"),
            DOM
        )
        .is_err()
    );
    assert!(
        root_pin_from_ctl(
            &format!("key proto=mesh_ca dom={DOM} issuer={issuer} kid=1 pub={}", "0".repeat(64)),
            DOM
        )
        .is_err()
    );
    assert!(
        root_pin_from_ctl(
            &format!(
                "key proto=mesh_ca dom={DOM} issuer={issuer} kid=1 pub={}",
                pubkey.to_uppercase()
            ),
            DOM
        )
        .is_err()
    );
    assert!(root_pin_from_ctl(&line, OTHER_DOM).unwrap_err().contains("no mesh_ca"));
    assert!(root_pin_from_ctl(&line.replace("key ", ""), DOM).unwrap_err().contains("no mesh_ca"));
}

#[test]
fn a_verified_newer_crl_is_installed_and_confirmed_again() {
    let dir = scratch("install");
    publish(&dir, &crl(3, 412, &[7]));
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(s.sync_at(NOW), Ok(Synced::Installed { seq: 3, epoch: 412 }));
    let installed = dir.join("dom").join(DOM).join(CRL_FILE);
    assert_eq!(fs::read(&installed).unwrap(), crl(3, 412, &[7]));
    assert_eq!(mtime(&installed), NOW);
    assert_eq!(s.floor(), Some(fields(3, 412)));
    assert_eq!(s.fresh(NOW), Ok(fields(3, 412)));
    assert_eq!(s.sync_at(NOW + 10), Ok(Synced::Confirmed { seq: 3, epoch: 412 }));

    // A shorter newer CRL replaces the file atomically; the bytes are exact.
    publish(&dir, &crl(4, 413, &[]));
    assert_eq!(s.sync_at(NOW), Ok(Synced::Installed { seq: 4, epoch: 413 }));
    assert_eq!(fs::read(&installed).unwrap(), crl(4, 413, &[]));
    assert_eq!(s.floor(), Some(fields(4, 413)));
}

#[test]
fn rollback_conflict_forgery_and_wrong_domain_leave_the_installed_crl() {
    let dir = scratch("rollback");
    let first = crl(5, 412, &[7]);
    publish(&dir, &first);
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    s.sync_at(NOW).unwrap();
    let installed = dir.join("dom").join(DOM).join(CRL_FILE);
    let kept = || fs::read(&installed).unwrap();

    publish(&dir, &crl(4, 412, &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("SequenceRollback"), "{err}");
    assert_eq!(kept(), first);

    publish(&dir, &crl(6, 411, &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("Rollback"), "{err}");
    assert_eq!(kept(), first);

    publish(
        &dir,
        &signed_crl(
            &root(),
            &SEED,
            CrlFields { seq: 6, min_valid_epoch: 0, current_epoch: 412 },
            &[],
            &[],
        ),
    );
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("FloorRollback"), "{err}");
    assert_eq!(kept(), first);

    publish(&dir, &signed_crl(&root(), &SEED, fields(5, 413), &[], &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("SequenceConflict"), "{err}");
    assert_eq!(kept(), first);

    publish(&dir, &crl(9, 500, &[]));
    let good = crl(9, 500, &[]);
    let mut forged_body = good.clone();
    forged_body[176] ^= 1;
    publish(&dir, &forged_body);
    assert!(s.sync_at(NOW).unwrap_err().contains("CRL refused"));
    let mut forged_sig = good;
    forged_sig[120] ^= 1;
    publish(&dir, &forged_sig);
    assert!(s.sync_at(NOW).unwrap_err().contains("CRL refused"));
    assert_eq!(kept(), first);

    let other = RootPin { domain: MeshDomain::from_name(OTHER_DOM), ..root() };
    publish(&dir, &signed_crl(&other, &SEED, fields(9, 500), &[], &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("DomainMismatch"), "{err}");
    assert_eq!(kept(), first);

    let other_issuer = RootPin {
        key: AuthorityKey { issuer_id: IssuerId::new(OTHER_ISSUER).unwrap(), ..root().key },
        ..root()
    };
    publish(&dir, &signed_crl(&other_issuer, &SEED, fields(9, 500), &[], &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("IssuerMismatch"), "{err}");
    assert_eq!(kept(), first);

    let other_key = RootPin {
        key: AuthorityKey { ed25519_pub: DalekEd25519.pubkey_from_seed(&OTHER_SEED), ..root().key },
        ..root()
    };
    publish(&dir, &signed_crl(&other_key, &OTHER_SEED, fields(9, 500), &[], &[]));
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("Signature"), "{err}");
    assert_eq!(kept(), first);

    // A restarted daemon restores its floor from the installed canonical file.
    publish(&dir, &crl(4, 412, &[]));
    let mut again = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(again.floor(), Some(fields(5, 412)));
    assert!(again.sync_at(NOW).unwrap_err().contains("SequenceRollback"));
    assert_eq!(kept(), first);
}

#[test]
fn old_crl_formats_and_old_labels_are_rejected_without_fallback() {
    let dir = scratch("old-format");
    let installed = dir.join("dom").join(DOM).join(CRL_FILE);

    let mut legacy = vec![0u8; 176];
    legacy[..8].copy_from_slice(b"R9CR\x01\0\x07\0");
    publish(&dir, &legacy);
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("Unsupported"), "{err}");
    assert!(!installed.exists(), "an old source CRL is never installed");

    let mut interim = crl(3, 412, &[7]);
    interim[..8].copy_from_slice(b"R9CRL002");
    publish(&dir, &interim);
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("Unsupported"), "{err}");
    assert!(!installed.exists());

    let mut old_label = crl(3, 412, &[7]);
    let signature = DalekEd25519.sign(&SEED, b"r9 mesh crl v2\0", &old_label[..112]);
    old_label[112..176].copy_from_slice(&signature);
    publish(&dir, &old_label);
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("Signature"), "{err}");
    assert!(!installed.exists());

    // Old persisted destination files refuse to open and never reset to empty.
    for old in [legacy.clone(), interim.clone(), old_label.clone()] {
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        fs::write(&installed, &old).unwrap();
        set_mtime(&installed, NOW);
        let err = Syncer::open(domain(&dir), root()).err().expect("old installed CRL must refuse");
        assert!(err.contains("installed CRL refused"), "{err}");
        assert_eq!(fs::read(&installed).unwrap(), old, "old installed state stays untouched");
    }
}

#[test]
fn confirming_the_crl_follows_a_fresh_authority_publication_date() {
    let dir = scratch("fresh");
    let list = crl(1, 1, &[]);
    publish_at(&dir, &list, NOW);
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(s.sync_at(NOW), Ok(Synced::Installed { seq: 1, epoch: 1 }));
    let installed = dir.join("dom").join(DOM).join(CRL_FILE);
    set_mtime(&installed, 1_000_000);
    let stamp = || CrlStamp { seq: 1, epoch: 1, published_unix: mtime(&installed) };
    assert!(!freshness(Some(&stamp()), 1, NOW).is_fresh(), "an old file date is stale");
    assert_eq!(s.sync_at(NOW), Ok(Synced::Confirmed { seq: 1, epoch: 1 }));
    assert_eq!(mtime(&installed), NOW, "confirmed file takes the source publication time");
    assert!(freshness(Some(&stamp()), 1, NOW).is_fresh());

    // Republishing identical bytes later refreshes the confirmed file's date.
    let later = NOW + 3 * EPOCH_SECS;
    publish_at(&dir, &list, later);
    assert_eq!(s.sync_at(later), Ok(Synced::Confirmed { seq: 1, epoch: 1 }));
    assert_eq!(mtime(&installed), later);
    assert_eq!(s.fresh(later), Ok(fields(1, 1)));
}

#[test]
fn a_stale_source_and_offline_restart_fail_closed() {
    let dir = scratch("stale");
    let list = crl(2, 5, &[9]);
    publish_at(&dir, &list, NOW);
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(s.sync_at(NOW), Ok(Synced::Installed { seq: 2, epoch: 5 }));
    let installed = dir.join("dom").join(DOM).join(CRL_FILE);

    // The same bytes with an expired source publication time cannot refresh it.
    let src = dir.join("authdom").join(DOM).join(CRL_FILE);
    let old = NOW - (MAX_CRL_AGE_EPOCHS + 1) * EPOCH_SECS;
    set_mtime(&src, old);
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("TooOld"), "{err}");
    assert_eq!(fs::read(&installed).unwrap(), list);
    assert_eq!(mtime(&installed), NOW);
    assert_eq!(s.floor(), Some(fields(2, 5)));

    // Future-dated source publication times are refused too.
    publish_at(&dir, &list, NOW + EPOCH_SECS + 1);
    let err = s.sync_at(NOW).unwrap_err();
    assert!(err.contains("CRL refused") && err.contains("FutureDated"), "{err}");

    // Offline: no source, installed list ages out and the restored floor holds.
    fs::remove_file(&src).unwrap();
    assert!(s.sync_at(NOW).unwrap_err().contains("No such file"));
    let expired = NOW + (MAX_CRL_AGE_EPOCHS + 1) * EPOCH_SECS;
    assert!(s.fresh(expired).is_err());
    let mut again = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(again.floor(), Some(fields(2, 5)));
    assert!(again.fresh(expired).is_err());
    assert!(again.sync_at(NOW).is_err());
    assert_eq!(fs::read(&installed).unwrap(), list);
}

#[test]
fn missing_installed_crl_starts_empty_and_missing_source_fails() {
    let dir = scratch("missing");
    let mut s = Syncer::open(domain(&dir), root()).unwrap();
    assert_eq!(s.floor(), None);
    assert!(s.fresh(NOW).unwrap_err().contains("NoCrl"));
    assert!(s.sync_at(NOW).is_err());
    assert!(!dir.join("dom").join(DOM).join(CRL_FILE).exists());
}
