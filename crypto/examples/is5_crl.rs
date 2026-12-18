//! Signed CRL cross-boundary profile, one shape per process for external RSS sampling.
use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::*;
use ds::idset64::IdSet64;
use std::time::Instant;

fn main() {
    let shape = std::env::args().nth(1).expect("sparse | dense");
    let pivot = 1u64 << 32;
    let ids: Vec<_> = match shape.as_str() {
        "dense" => (pivot - 4096..pivot + 4096).collect(),
        "sparse" => (0..8192).map(|i| pivot - 1 + i * (pivot + 1)).collect(),
        _ => panic!("expected sparse or dense"),
    };
    let seed = [71; 32];
    let pin = RootPin {
        domain: Domain::from_name("profile.test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
        },
    };
    let set = IdSet64::from_sorted_unique(&ids).unwrap();
    let fields = CrlFields { seq: 1, current_epoch: 7, min_valid_epoch: 1 };
    let wire = fields.sign(&pin, &set, &[(pin.key.issuer_id, &set)], &seed).unwrap();
    let start = Instant::now();
    let state = CrlState::restore(VerifiedCrl::verify(&wire, &pin, 100).unwrap());
    let verify = start.elapsed();
    let list = state.fresh(100).unwrap();
    let start = Instant::now();
    for id in ids {
        let serial = Serial::new(id).unwrap();
        let entry = CertificateRef { domain: pin.domain, issuer_id: pin.key.issuer_id, serial };
        assert!(list.is_certificate_revoked(entry));
        assert!(!list.is_certificate_revoked(CertificateRef {
            issuer_id: IssuerId::new([2; 16]).unwrap(),
            ..entry
        }));
        assert!(list.is_user_revoked(pin.domain, Uid::new(id).unwrap()));
    }
    assert!(!list.is_user_revoked(pin.domain, Uid::new(1).unwrap()));
    println!(
        "{shape} bytes={} verify={verify:?} lookups={} elapsed={:?}",
        wire.len(),
        8192 * 3 + 1,
        start.elapsed()
    );
}
