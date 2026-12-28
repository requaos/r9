//! Host gates for the `roadssrv` authority core and the `r9-roads` verifier.

#![forbid(unsafe_code)]

use crypto::identity::{AuthorityKey, Certificate, Domain, KeyId, RootPin, Subject, Uid};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use ds::idset64::IdSet64;
use r9_rbac::PermMask;
use r9_roads::{
    FederationError, ProviderRegistry, TrustedProvider, verify_domain_gateway,
    verify_federated_cert,
};
use roadssrv::{
    ClaimRequest, CrlPublisher, POP_LEN, PopProofRecord, PopRegistry, SignedServiceRecord,
    SingleOperatorSigner, UnsignedRoadsCert, VerifiedCrl, decode_enroll_bundle,
    encode_enroll_bundle,
};

const DOMAIN: &str = "litho-jv.roads";

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn beacon(seed: u8) -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&[seed; 32])
}

fn signer() -> SingleOperatorSigner {
    SingleOperatorSigner::new([0x42u8; 32], 1, DOMAIN).unwrap()
}

fn user_unsigned(
    signer: &SingleOperatorSigner,
    serial: u64,
    uid_value: u64,
    groups: &[u64],
) -> UnsignedRoadsCert {
    let pubkey = X25519.pubkey_from_secret(&[serial as u8; 32]);
    UnsignedRoadsCert::new_user(
        1,
        1,
        100,
        serial,
        uid(uid_value),
        set(groups),
        signer.roads_hash,
        pubkey,
        beacon(0x77),
    )
    .unwrap()
}

fn pairwise_unsigned(signer: &SingleOperatorSigner, serial: u64) -> UnsignedRoadsCert {
    let pubkey = X25519.pubkey_from_secret(&[serial as u8; 32]);
    UnsignedRoadsCert::new_pairwise(
        1,
        1,
        100,
        serial,
        set(&[0, 1]),
        signer.roads_hash,
        pubkey,
        beacon(0x78),
    )
    .unwrap()
}

fn provider(signer: &SingleOperatorSigner) -> TrustedProvider {
    TrustedProvider::new(
        1,
        DOMAIN,
        signer.ca_kid,
        signer.ca_pub,
        IdSet64::new(),
        PermMask::ALL_V1,
    )
    .unwrap()
}

fn registry(signer: &SingleOperatorSigner) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.add(provider(signer)).unwrap();
    registry
}

fn empty_crl(signer: &SingleOperatorSigner) -> VerifiedCrl {
    let mut publisher = CrlPublisher::new(signer.ca_kid, signer.roads_hash);
    let published = signer.sign_crl(&mut publisher);
    CrlPublisher::verify(&published.bytes, &signer.root_pin(), 1, 100).unwrap()
}

fn root_pin(signer: &SingleOperatorSigner) -> RootPin {
    RootPin {
        domain: Domain(signer.roads_hash),
        key: AuthorityKey {
            issuer_id: signer.issuer_id,
            kid: KeyId::new(signer.ca_kid).unwrap(),
            ed25519_pub: signer.ca_pub,
        },
    }
}

#[test]
fn roadssrv_wire_records_roundtrip_and_refuse_authority() {
    let signer = signer();
    let user = user_unsigned(&signer, 77, 500, &[0, 12, 13]);
    let user_cred = signer.sign_user_cert(&user).unwrap();
    let gateway = UnsignedRoadsCert::new_domain_gateway(
        1,
        1,
        100,
        78,
        signer.roads_hash,
        X25519.pubkey_from_secret(&[0x22u8; 32]),
        beacon(0x77),
    )
    .unwrap();
    let gateway_cred = signer.sign_gateway_cert(&gateway).unwrap();

    let bundle = encode_enroll_bundle(&root_pin(&signer), 1, 900, &user_cred, &gateway_cred).unwrap();
    assert_eq!(&bundle[..8], b"R9ENROL\0");
    let decoded = decode_enroll_bundle(&bundle).unwrap();
    assert_eq!(decoded.root(), &root_pin(&signer));
    assert_eq!(decoded.epoch(), 1);
    assert_eq!(decoded.user_credential().leaf().fields.reference.serial.get(), 77);
    assert_eq!(decoded.gateway_credential().leaf().fields.subject, Subject::Node);
    assert_eq!(decoded.gateway_credential().leaf().fields.reference.serial.get(), 78);

    let mut old_bundle = bundle.clone();
    old_bundle[..8].copy_from_slice(b"R9EB1\0\0\0");
    assert!(decode_enroll_bundle(&old_bundle).is_err());
    let legacy_cert = [0u8; 152];
    assert!(Certificate::from_bytes(&legacy_cert).is_err());

    let claim = ClaimRequest { ticket_id: [7u8; 16], claim_body: [9u8; 64] };
    assert_eq!(ClaimRequest::from_bytes(&claim.to_bytes()).unwrap(), claim);

    let proven_pub = X25519.pubkey_from_secret(&[0x33u8; 32]);
    let proof = PopProofRecord::new(
        signer.roads_hash,
        signer.issuer_id,
        77,
        uid(500),
        4,
        proven_pub,
    )
    .unwrap();
    assert_eq!(proof.to_bytes().len(), POP_LEN);
    assert_eq!(PopProofRecord::from_bytes(&proof.to_bytes()).unwrap(), proof);
    assert!(proof.proves_key(&proven_pub));
    let mut bad_proof = proof.to_bytes();
    bad_proof[58] = 1;
    assert!(PopProofRecord::from_bytes(&bad_proof).is_err());
}

#[test]
fn single_operator_issue_is_accepted_by_the_domain_verifier() {
    let signer = signer();
    let user = user_unsigned(&signer, 77, 500, &[0, 12, 13]);
    let cred = signer.sign_user_cert(&user).unwrap();
    let peer_pub = X25519.pubkey_from_secret(&[77u8; 32]);
    let crl = empty_crl(&signer);
    let fresh = crl.fresh(100).unwrap();

    let identity =
        verify_federated_cert(&cred, &registry(&signer), &peer_pub, 10, &fresh).unwrap();
    assert_eq!(identity.roads_uid, uid(500));
    assert_eq!(identity.serial_id(), 77);
    assert_eq!(identity.reference, cred.leaf().fields.reference);
    assert!(identity.granted_groups.contains(12));
    assert!(identity.granted_groups.contains(13));

    let gateway = UnsignedRoadsCert::new_domain_gateway(
        1,
        1,
        100,
        78,
        signer.roads_hash,
        X25519.pubkey_from_secret(&[0x22u8; 32]),
        beacon(0x77),
    )
    .unwrap();
    let gateway_cred = signer.sign_gateway_cert(&gateway).unwrap();
    let gateway_identity = verify_domain_gateway(
        &gateway_cred,
        &registry(&signer),
        &X25519.pubkey_from_secret(&[0x22u8; 32]),
        10,
        &fresh,
    )
    .unwrap();
    assert_eq!(gateway_identity.serial_id(), 78);

    // A gateway credential is not accepted as a user principal.
    assert_eq!(
        verify_federated_cert(
            &gateway_cred,
            &registry(&signer),
            &X25519.pubkey_from_secret(&[0x22u8; 32]),
            10,
            &fresh,
        ),
        Err(FederationError::MissingUserRole)
    );

    // Retired 152-byte authority image is rejected.
    assert!(Certificate::from_bytes(&[0u8; 152]).is_err());
}

#[test]
fn pop_registry_activates_and_sweeps_before_the_crl_publishes() {
    let signer = signer();
    let mut registry = PopRegistry::new();
    let master = user_unsigned(&signer, 90, 600, &[0, 1]);
    let (_cred, record) = signer.enroll_cert(&mut registry, &master, 5_000).unwrap();
    let proof = PopProofRecord::new(
        record.domain_hash,
        record.issuer_id,
        record.serial_id,
        record.master_roads_uid,
        1,
        record.expected_x25519_pub,
    )
    .unwrap();
    let active = registry.verify_and_activate_pop(&proof, 1_000).unwrap();
    assert_eq!(active.state, roadssrv::SerialLifecycle::Active);

    let pairwise = pairwise_unsigned(&signer, 91);
    signer.enroll_pairwise_cert(&mut registry, uid(600), &pairwise, 1_000).unwrap();
    let pairwise_2 = pairwise_unsigned(&signer, 92);
    signer.enroll_pairwise_cert(&mut registry, uid(600), &pairwise_2, 1_000).unwrap();
    assert_eq!(registry.collect_all_serials_for_uid_revocation(uid(600)), vec![90, 91, 92]);

    let expired = user_unsigned(&signer, 93, 700, &[0, 1]);
    signer.enroll_cert(&mut registry, &expired, 500).unwrap();
    assert_eq!(registry.sweep_expired_pending_pop(501), vec![93]);

    let mut crl = CrlPublisher::new(signer.ca_kid, signer.roads_hash);
    for serial in registry.collect_all_serials_for_uid_revocation(uid(600)) {
        crl.revoke_serial(serial);
    }
    crl.revoke_uid(uid(600));
    crl.revoke_serial(93);
    let published = signer.sign_crl(&mut crl);
    let verified =
        CrlPublisher::verify(&published.bytes, &signer.root_pin(), 1, 100).unwrap();
    assert!(verified.contains_serial(90));
    assert!(verified.contains_serial(91));
    assert!(verified.contains_uid(uid(600)));
    assert!(verified.contains_serial(93));
    assert!(!verified.contains_uid(uid(700))); // a squatted serial never burns the UID
}

#[test]
fn signed_service_record_roundtrips_and_rejects_tamper() {
    let signer = signer();
    let record = SignedServiceRecord {
        gateway_cert_serial: 78,
        required_groups: set(&[0, 12, 13]),
        published_epoch: 1,
        expires_epoch: 100,
        port: 564,
        roads_domain_hash: signer.roads_hash,
        member_domain_hash: crypto::mac::hash_auth_domain("acme.r9"),
        gateway_node_id: crypto::mac::node_id_from_pubkey(
            &X25519.pubkey_from_secret(&[0x22u8; 32]),
        ),
        res_class: "gpu".to_owned(),
        res_instance: "spot-infer".to_owned(),
        dial_endpoint: "tcp!edge.acme.com!564".to_owned(),
        tags: "venus,24G".to_owned(),
        ed25519_sig: [0u8; 64],
    };
    let signed = signer.sign_service_record(record.clone()).unwrap();
    let raw = signed.to_bytes().unwrap();
    assert!(raw.len() > 256);
    let verified = SignedServiceRecord::verify_from_bytes(
        &DalekEd25519,
        &signer.ca_pub,
        &signer.roads_hash,
        &raw,
    )
    .unwrap();
    assert_eq!(verified.res_class, "gpu");
    assert!(verified.required_groups.len() == 3 && verified.required_groups.iter().eq([0, 12, 13]));

    let mut old_tag = raw.clone();
    old_tag[..8].copy_from_slice(b"R9RSVC01");
    assert!(
        SignedServiceRecord::verify_from_bytes(
            &DalekEd25519,
            &signer.ca_pub,
            &signer.roads_hash,
            &old_tag
        )
        .is_err()
    );

    let mut tampered = raw;
    tampered[80] ^= 1;
    assert!(
        SignedServiceRecord::verify_from_bytes(
            &DalekEd25519,
            &signer.ca_pub,
            &signer.roads_hash,
            &tampered
        )
        .is_err()
    );
}
