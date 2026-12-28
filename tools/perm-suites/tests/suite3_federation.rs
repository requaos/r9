//! Suite 3 (`PERM-03`): two-domain federation, explicit full-width UID/GID
//! mapping, Tier-0 attenuation, and fail-closed canonical CRL revocation.

#![forbid(unsafe_code)]

use crypto::identity::Revocations;
use fossil::rbac::RbacCaller;
use perm_suites::fixture::*;
use r9_9p::OREAD;
use r9_rbac::{PermMask, PolicyScopeIndex};
use r9_roads::{FederationError, Tier, anonymous_filter, check_active_cap_token, tier_policy};
use roadssrv::CrlPublisher;

#[test]
fn partner_alice_maps_to_the_federated_uid_partition() {
    let lab = DomainAuthority::lab();
    let policy = compile_federated_policy(&lab, 1);
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2101, uid(ALICE_PARTNER_UID), set(&[ALICE_ORIGIN_GID]));
    let alice = verify_partner_leaf(&partner, &cert, None).expect("verified partner leaf");

    assert_eq!(alice.provider_slot, 1);
    assert_eq!(alice.roads_uid, uid(ALICE_PARTNER_UID));
    assert!(alice.granted_groups.contains(ALICE_ORIGIN_GID));
    assert_eq!(alice.serial_id(), 2101);
    assert!(is_registered(&policy, &alice));

    let principal = policy.principal(1, uid(ALICE_PARTNER_UID)).expect("alice's principal row");
    assert_eq!(principal.mapped_uid, uid(ALICE_MAPPED_UID));
    assert!(
        principal.mapped_uid.get() > u64::from(u32::MAX),
        "explicit mapped UID is full-width rather than packed or high-bit derived"
    );
    assert_ne!(principal.mapped_uid, uid(LARRY_UID));
    assert_eq!(policy_mapped_uid(&policy, &alice), Some(principal.mapped_uid));
    let caller = ingress_caller(&policy, &alice).expect("registered federated caller");
    match caller {
        RbacCaller::User { provider_slot, uid: caller_uid, granted_groups } => {
            assert_eq!(provider_slot, 1);
            assert_eq!(caller_uid, uid(ALICE_PARTNER_UID));
            assert!(granted_groups.contains(ALICE_ORIGIN_GID));
        }
        other => panic!("expected an explicit federated caller, got {other:?}"),
    }

    let context = alice.resolve_ctx(&policy).expect("alice context");
    let index = PolicyScopeIndex::new(&policy);
    let alice_scope = policy.scope_by_path("/federated/alice").expect("alice scope");
    assert!(context.evaluate_scope(&index, alice_scope.scope_id).contains(PermMask::READ));
    assert!(context.evaluate_scope(&index, alice_scope.scope_id).contains(PermMask::WRITE));

    let image = FossilImage::seeded();
    let mut fs = image.open_fs(&policy);
    let caller = ingress_caller(&policy, &alice).expect("alice caller");
    let mut public = vec![0u8; 64];
    let n = fs.read_as(caller.clone(), b"/pub/readme.txt", 0, &mut public).expect("public read");
    assert_eq!(&public[..n], b"lab public readme");

    fs.write_as(caller.clone(), b"/federated/alice/secret.txt", 0, b"alice wrote here")
        .expect("alice write");
    assert!(
        fs.lookup_as(caller, b"/usr/larry/private/notes.txt").is_err(),
        "the federated member must not reach a private native tree"
    );
}

#[test]
fn unregistered_partner_identity_is_attenuated_to_tier_zero() {
    let lab = DomainAuthority::lab();
    let policy = compile_federated_policy(&lab, 1);
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2201, uid(3001), set(&[]));
    let unknown = verify_partner_leaf(&partner, &cert, None).expect("valid but unregistered leaf");

    assert_eq!(classify_partner(&partner.registry(), &cert), Tier::RoadsVerified);
    assert!(!is_registered(&policy, &unknown));
    assert!(
        ingress_caller(&policy, &unknown).is_none(),
        "absent PrincipalTable row is denied with no derived synthetic caller"
    );
    assert!(
        unknown.resolve_ctx(&policy).is_none(),
        "no transient provider-default guest is synthesized for an absent row"
    );

    let anonymous_ctx = policy.resolve_anonymous();
    let index = PolicyScopeIndex::new(&policy);
    let public = policy.scope_by_path("/pub").expect("public scope");
    let private = policy.scope_by_path("/usr/larry/private").expect("private scope");
    assert!(anonymous_ctx.evaluate_scope(&index, public.scope_id).contains(PermMask::READ));
    assert!(!anonymous_ctx.evaluate_scope(&index, private.scope_id).contains(PermMask::WALK));

    let tier0 = tier_policy(Tier::Anonymous);
    assert!(!tier0.stateful_handles && !tier0.qtleased);
    let capped = anonymous_filter(PermMask::ALL_V1);
    assert!(capped.contains(PermMask::READ));
    assert!(!capped.contains(PermMask::WRITE));

    let image = FossilImage::seeded();
    let mut guest = image.open(&policy);
    let root = guest
        .attach(&format!("native:{UNREGISTERED_LOCAL_UID}"), "/")
        .expect("explicit local guest attach");
    let public_fid = guest.walk_path(root, &["pub", "readme.txt"]).expect("guest public walk");
    guest.open(public_fid, OREAD).expect("guest public open");
    assert_eq!(guest.read_all(public_fid).expect("guest public read"), b"lab public readme");
    assert!(
        guest.walk_path(root, &["usr", "larry", "private", "notes.txt"]).is_err(),
        "the explicit guest cannot enter a private native tree"
    );

    let mut anonymous = image.open(&policy);
    let root = anonymous.attach("", "/").expect("anonymous attach");
    let public_fid = anonymous.walk_path(root, &["pub", "readme.txt"]).expect("anon public walk");
    anonymous.open(public_fid, OREAD).expect("anon public open");
    assert_eq!(anonymous.read_all(public_fid).expect("anon public read"), b"lab public readme");
    assert!(anonymous.walk(root, &["usr"]).is_err(), "anonymous is denied the native tree");
}

#[test]
fn revoked_partner_serial_denies_ingress_fail_closed() {
    let mut partner =
        PartnerAuthority::new(PARTNER_DOMAIN, 7, derive_seed(b"partner ca", PARTNER_DOMAIN, 0));
    let cert = partner.issue_user_cert(2301, uid(ALICE_PARTNER_UID), set(&[ALICE_ORIGIN_GID]));
    let serial = cert.leaf().fields.reference.serial.get();
    let mut publisher = CrlPublisher::new(partner.kid, partner.roads_hash);
    assert!(publisher.revoke_serial(serial));
    let revoked_roar = partner.publish_crl(&mut publisher);
    assert_eq!(&revoked_roar.bytes[..8], b"R9CRL\0\0\0");

    let mirror =
        verify_partner_crl(&partner, &revoked_roar.bytes, 1).expect("verified revoked.roar");
    assert_eq!(mirror.crl_seq, revoked_roar.crl_seq);
    let reference = cert.leaf().fields.reference;
    let fresh = mirror.fresh(PARTNER_NOW_SEC).expect("fresh mirror");
    assert!(fresh.is_certificate_revoked(reference));

    let refused = verify_partner_leaf(&partner, &cert, Some(&mirror))
        .expect_err("a revoked serial must not verify");
    assert!(matches!(refused, FederationError::RevokedSerial(value) if value == serial));

    let active = check_active_cap_token(
        &partner.trusted_provider(),
        serial,
        Some(uid(ALICE_PARTNER_UID)),
        Some(&fresh),
        None,
    )
    .expect_err("an active capability with a revoked serial must fail");
    assert!(matches!(active, FederationError::RevokedSerial(value) if value == serial));
}
