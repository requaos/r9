//! Host pins for the encoding-independent CRL freshness and epoch policy
//! (`crypto::crl`), plus rejection of the retired legacy `R9CR` envelope.

use crypto::crl::{
    Advance, CrlStamp, EPOCH_SECS, Freshness, MAX_CRL_AGE_EPOCHS, Stale, current_epoch,
    freshness,
};
use crypto::identity::{AuthorityKey, CrlError, Domain, IssuerId, KeyId, RootPin, VerifiedCrl};
use crypto::key::{DalekEd25519, Ed25519Signer};

const NOW: u64 = 1_800_000_000;
const DAY: u64 = EPOCH_SECS;

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name("example.dom"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x44; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x11; 32]),
        },
    }
}

fn stamp(seq: u64, epoch: u16, published_unix: u64) -> CrlStamp {
    CrlStamp { seq, epoch, published_unix }
}

#[test]
fn freshness_and_epoch_policy_are_scalar_and_encoding_independent() {
    assert_eq!(EPOCH_SECS, 86_400);
    assert_eq!(MAX_CRL_AGE_EPOCHS, 2);
    assert_eq!(freshness(None, 0, NOW), Freshness::Stale(Stale::NoCrl));
    assert_eq!(
        freshness(Some(&stamp(1, 0, NOW)), 0, NOW),
        Freshness::Stale(Stale::NoEpoch { seq: 1 })
    );
    assert_eq!(
        freshness(Some(&stamp(2, 411, NOW)), 412, NOW),
        Freshness::Rollback { epoch: 411, newest: 412 }
    );
    assert_eq!(
        freshness(Some(&stamp(2, 412, NOW + DAY + 1)), 412, NOW),
        Freshness::Stale(Stale::FutureDated)
    );
    assert_eq!(
        freshness(Some(&stamp(2, 412, NOW - 2 * DAY - 1)), 412, NOW),
        Freshness::Stale(Stale::TooOld { epoch: 412, age_secs: 2 * DAY + 1 })
    );
    assert_eq!(freshness(Some(&stamp(2, 412, NOW - DAY)), 412, NOW), Freshness::Fresh);
    assert!(freshness(Some(&stamp(2, 413, NOW)), 412, NOW).is_fresh());
    assert_eq!(current_epoch(412, 1), 412);
    assert_eq!(current_epoch(3, 7), 7);
    let _ = Advance::Same;
    let _ = Advance::Newer;
}

#[test]
fn legacy_r9cr_crl_envelope_is_rejected() {
    let mut legacy = vec![0u8; 144];
    legacy[..4].copy_from_slice(b"R9CR");
    legacy[4] = 1;
    assert!(matches!(
        VerifiedCrl::verify(&legacy, &pin(), NOW).err(),
        Some(CrlError::Length | CrlError::Unsupported)
    ));
}
