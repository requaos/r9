use std::path::PathBuf;

use crypto::cert::{DalekEd25519, Ed25519Signer, RoaringSet, SignedCrlHeader, hash_auth_domain};
use crypto::crl::{CrlFloor, CrlStamp, freshness};

use super::*;

const SEED: [u8; 32] = [0x11; 32];
const DOM: &str = "example.dom";

fn authority() -> InlineAuthorityDir {
    InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        delegated: None,
    }
}

fn crl(seq: u64, epoch: u16, serials: &[u32]) -> Vec<u8> {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &SEED,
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

fn publish(dir: &Path, raw: &[u8]) {
    fs::write(dir.join("authdom").join(DOM).join(CRL_FILE), raw).unwrap();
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
fn a_verified_newer_crl_is_installed_and_confirmed_again() {
    let dir = scratch("install");
    publish(&dir, &crl(3, 412, &[7]));
    let mut s = Syncer::new(domain(&dir), authority());
    assert_eq!(s.sync(), Ok(Synced::Installed { seq: 3, epoch: 412 }));
    let installed = fs::read(dir.join("dom").join(DOM).join(CRL_FILE)).unwrap();
    assert_eq!(installed, crl(3, 412, &[7]));
    assert_eq!(s.sync(), Ok(Synced::Confirmed { seq: 3, epoch: 412 }));

    // A shorter newer CRL truncates; the file is the authority's bytes.
    publish(&dir, &crl(4, 413, &[]));
    assert_eq!(s.sync(), Ok(Synced::Installed { seq: 4, epoch: 413 }));
    assert_eq!(fs::read(dir.join("dom").join(DOM).join(CRL_FILE)).unwrap(), crl(4, 413, &[]));
    assert_eq!(s.floor(), CrlFloor { seq: 4, epoch: 413 });
}

#[test]
fn a_rollback_or_a_forgery_is_refused_and_the_installed_crl_stays() {
    let dir = scratch("rollback");
    publish(&dir, &crl(5, 412, &[7]));
    let mut s = Syncer::new(domain(&dir), authority());
    s.sync().unwrap();
    let installed = || fs::read(dir.join("dom").join(DOM).join(CRL_FILE)).unwrap();

    publish(&dir, &crl(4, 412, &[]));
    assert!(s.sync().unwrap_err().contains("CrlStaleSequence"));
    publish(&dir, &crl(6, 411, &[]));
    assert!(s.sync().unwrap_err().contains("epoch 411 is below epoch 412"));
    let mut forged = crl(9, 500, &[]);
    forged[20] = 0;
    forged[60] ^= 1;
    publish(&dir, &forged);
    assert!(s.sync().unwrap_err().contains("CRL refused"));
    assert_eq!(installed(), crl(5, 412, &[7]), "nothing older or forged was installed");

    // A restarted crlsync takes its floor from the installed file.
    publish(&dir, &crl(4, 412, &[]));
    let mut again = Syncer::new(domain(&dir), authority());
    assert_eq!(again.floor(), CrlFloor { seq: 5, epoch: 412 });
    assert!(again.sync().is_err());
}

#[test]
fn confirming_the_crl_keeps_the_installed_file_fresh() {
    let dir = scratch("fresh");
    publish(&dir, &crl(1, 1, &[]));
    let mut s = Syncer::new(domain(&dir), authority());
    s.sync().unwrap();
    let path = dir.join("dom").join(DOM).join(CRL_FILE);
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    let mtime = |p: &Path| {
        fs::metadata(p)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let stamp = |p: &Path| CrlStamp { seq: 1, epoch: 1, published_unix: mtime(p) };
    assert!(!freshness(Some(&stamp(&path)), 1, now).is_fresh(), "an old date is stale");
    assert_eq!(s.sync(), Ok(Synced::Confirmed { seq: 1, epoch: 1 }));
    assert!(freshness(Some(&stamp(&path)), 1, now).is_fresh(), "confirmed, dated again");
}
