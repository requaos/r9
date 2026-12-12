//! Suite 3 (`PERM-03`): two-domain federation, high-partition UID mapping,
//! Tier-0 attenuation, and fail-closed CRL revocation.

#![forbid(unsafe_code)]

use perm_suites::fixture::*;
use r9_9p::OREAD;
use r9_rbac::{ANON_UID, FEDERATED_UID_HIGH_BIT, PermMask, PolicyScopeIndex};
use r9_roads::{FederationError, Tier, anonymous_filter, check_active_cap_token, tier_policy};
use roadssrv::CrlPublisher;

#[test]
fn partner_alice_maps_to_the_federated_uid_partition() {
    let lab = DomainAuthority::lab();
    let policy = compile_federated_policy(&lab, 1);
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2101, ALICE_PARTNER_UID, 0x10);
    let alice = verify_partner_leaf(&partner, &cert, None).expect("verified partner leaf");

    assert_eq!(
        alice.mapped_local_uid,
        expected_mapped_uid(&partner, ALICE_PARTNER_UID),
        "r9-roads derives its ingress UID from the provider hash"
    );
    assert_ne!(
        alice.mapped_local_uid & FEDERATED_UID_HIGH_BIT,
        0,
        "the r9-roads UID lives in the federated partition"
    );
    assert_ne!(alice.mapped_local_uid, ANON_UID);
    assert!(is_registered(&policy, &alice));

    let principal = policy.principal(1, ALICE_PARTNER_UID).expect("alice's principal row");
    assert_ne!(
        principal.mapped_local_uid & FEDERATED_UID_HIGH_BIT,
        0,
        "the signed policy row's UID also lives in the federated partition"
    );
    assert_ne!(principal.mapped_local_uid, ANON_UID);
    assert_ne!(principal.mapped_local_uid, LARRY_UID);
    assert_eq!(policy_mapped_uid(&policy, &alice), Some(principal.mapped_local_uid));
    assert_eq!(ingress_caller(&policy, &alice).uid, principal.mapped_local_uid);

    let context = alice.resolve_ctx(&policy).expect("alice context");
    let index = PolicyScopeIndex::new(&policy);
    let alice_scope = policy.scope_by_path("/federated/alice").expect("alice scope");
    assert!(context.evaluate_scope(&index, alice_scope.scope_id).contains(PermMask::READ));
    assert!(context.evaluate_scope(&index, alice_scope.scope_id).contains(PermMask::WRITE));

    let image = FossilImage::seeded();
    let mut session = image.open(&policy);
    let uname = ingress_uname(&policy, &alice);
    let root = session.attach(&uname, "/").expect("alice attach");
    let public = session.walk_path(root, &["pub", "readme.txt"]).expect("public walk");
    session.open(public, OREAD).expect("public open");
    assert_eq!(session.read_all(public).expect("public read"), b"lab public readme");

    let secret = session
        .walk_path(root, &["federated", "alice", "secret.txt"])
        .expect("alice private federated walk");
    session.open(secret, r9_9p::ORDWR).expect("alice write open");
    session.write(secret, 0, b"alice wrote here").expect("alice write");

    assert!(
        session.walk_path(root, &["usr", "larry", "private", "notes.txt"]).is_err(),
        "the federated member must not reach a private native tree"
    );
}

#[test]
fn unregistered_partner_identity_is_attenuated_to_tier_zero() {
    let lab = DomainAuthority::lab();
    let policy = compile_federated_policy(&lab, 1);
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2201, 3001, 0);
    let unknown = verify_partner_leaf(&partner, &cert, None).expect("valid but unregistered leaf");

    assert_eq!(classify_partner(&partner.registry(), &cert), Tier::RoadsVerified);
    assert!(!is_registered(&policy, &unknown));
    let caller = ingress_caller(&policy, &unknown);
    assert_eq!(caller.uid, UNREGISTERED_LOCAL_UID);
    assert!(caller.uid < FEDERATED_UID_HIGH_BIT);
    assert_ne!(caller.uid, ANON_UID);

    let context = unknown.resolve_ctx(&policy).expect("provider default guest context");
    let index = PolicyScopeIndex::new(&policy);
    let public = policy.scope_by_path("/pub").expect("public scope");
    let private = policy.scope_by_path("/usr/larry/private").expect("private scope");
    assert!(context.evaluate_scope(&index, public.scope_id).contains(PermMask::READ));
    assert!(!context.evaluate_scope(&index, private.scope_id).contains(PermMask::WALK));

    let tier0 = tier_policy(Tier::Anonymous);
    assert!(!tier0.stateful_handles && !tier0.qtleased);
    let capped = anonymous_filter(PermMask::ALL_V1);
    assert!(capped.contains(PermMask::READ));
    assert!(!capped.contains(PermMask::WRITE));

    let image = FossilImage::seeded();
    let mut guest = image.open(&policy);
    let root = guest.attach("native:9999", "/").expect("attenuated guest attach");
    let public_fid = guest.walk_path(root, &["pub", "readme.txt"]).expect("guest public walk");
    guest.open(public_fid, OREAD).expect("guest public open");
    assert_eq!(guest.read_all(public_fid).expect("guest public read"), b"lab public readme");
    assert!(
        guest.walk_path(root, &["usr", "larry", "private", "notes.txt"]).is_err(),
        "the unregistered guest cannot enter a private native tree"
    );

    let mut anonymous = image.open(&policy);
    let root = anonymous.attach("", "/").expect("anonymous attach");
    let public_fid = anonymous.walk_path(root, &["pub", "readme.txt"]).expect("anon public walk");
    anonymous.open(public_fid, OREAD).expect("anon public open");
    assert_eq!(anonymous.read_all(public_fid).expect("anon public read"), b"lab public readme");
    assert!(anonymous.walk(root, &["usr"]).is_err(), "ANON_UID is denied the native tree");
}

#[test]
fn revoked_partner_serial_denies_ingress_fail_closed() {
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2301, ALICE_PARTNER_UID, 0x10);
    let serial = cert.serial_id();
    let mut publisher = CrlPublisher::new(partner.kid, partner.roads_hash);
    assert!(publisher.revoke_serial(serial));
    let revoked_roar = partner.publish_crl(&mut publisher);

    let mirror =
        verify_partner_crl(&partner, &revoked_roar.bytes, 1).expect("verified revoked.roar");
    assert_eq!(mirror.crl_seq, revoked_roar.crl_seq);
    assert!(mirror.contains_serial(serial));

    let refused = verify_partner_leaf(&partner, &cert, Some(&mirror.serials))
        .expect_err("a revoked serial must not verify");
    assert!(matches!(refused, FederationError::RevokedSerial(value) if value == serial));

    let active = check_active_cap_token(
        &partner.trusted_provider(),
        serial,
        ALICE_PARTNER_UID,
        Some(&mirror.serials),
        None,
    )
    .expect_err("an active capability with a revoked serial must fail");
    assert!(matches!(active, FederationError::RevokedSerial(value) if value == serial));
}
