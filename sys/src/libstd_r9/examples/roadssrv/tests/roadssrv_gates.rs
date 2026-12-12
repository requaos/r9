//! Host gates for the `roadssrv` authority core and the `r9-roads` verifier.

#![forbid(unsafe_code)]

use crypto::cert::{CertFlags, DalekEd25519};
use crypto::noise_ik::Dh25519;
use r9_rbac::PermMask;
use r9_roads::{
    FederationError, ProviderRegistry, TrustedProvider, verify_domain_gateway,
    verify_federated_cert,
};
use roadssrv::{
    ClaimRequest, CrlPublisher, PopProofRecord, PopRegistry, SERVICE_REC_LEN, SignedServiceRecord,
    SingleOperatorSigner, UnsignedRoadsCert, decode_enroll_bundle, encode_enroll_bundle,
};

fn signer() -> SingleOperatorSigner {
    SingleOperatorSigner::new([0x42u8; 32], 1, "litho-jv.roads").unwrap()
}

fn user_unsigned(
    signer: &SingleOperatorSigner,
    serial: u32,
    uid: u32,
    claims: u64,
) -> UnsignedRoadsCert {
    let pubkey = crypto::noise_ik::X25519.pubkey_from_secret(&[serial as u8; 32]);
    UnsignedRoadsCert::new_user(1, 1, 100, serial, uid, uid == 0, claims, signer.roads_hash, pubkey)
        .unwrap()
}

fn provider(signer: &SingleOperatorSigner) -> TrustedProvider {
    TrustedProvider::new(
        1,
        "litho-jv.roads",
        signer.ca_kid,
        signer.ca_pub,
        0x0000_0000_0000_3000,
        PermMask::ALL_V1,
    )
    .unwrap()
}

fn registry(signer: &SingleOperatorSigner) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.add(provider(signer)).unwrap();
    registry
}

#[test]
fn roadssrv_wire_records_roundtrip_and_refuse_authority() {
    let signer = signer();
    let user = user_unsigned(&signer, 77, 500, 0x0003);
    let user_cert = signer.sign_user_cert(&user).unwrap();
    let gateway = UnsignedRoadsCert::new_domain_gateway(
        1,
        1,
        100,
        78,
        signer.roads_hash,
        crypto::noise_ik::X25519.pubkey_from_secret(&[0x22u8; 32]),
    )
    .unwrap();
    let gateway_cert = signer.sign_gateway_cert(&gateway).unwrap();

    let bundle = encode_enroll_bundle(1, &signer.ca_pub, &user_cert, &gateway_cert);
    let decoded = decode_enroll_bundle(&bundle).unwrap();
    assert_eq!(decoded.ca_kid, 1);
    assert_eq!(decoded.user_cert.serial_id(), 77);
    assert_eq!(decoded.edge_cert.cert_flags, CertFlags::NODE);

    let mut with_subca = bundle;
    with_subca[196] = 1;
    assert!(decode_enroll_bundle(&with_subca).is_err());

    let claim = ClaimRequest { ticket_id: [7u8; 16], claim_body: [9u8; 64] };
    assert_eq!(ClaimRequest::from_bytes(&claim.to_bytes()).unwrap(), claim);

    let proof = PopProofRecord {
        serial_id: 77,
        principal_uid: 500,
        proven_x25519_pub: [0x33u8; 32],
        handshake_epoch: 4,
    };
    assert_eq!(PopProofRecord::from_bytes(&proof.to_bytes()).unwrap(), proof);
    let mut bad_proof = proof.to_bytes();
    bad_proof[50] = 1;
    assert!(PopProofRecord::from_bytes(&bad_proof).is_err());
}

#[test]
fn single_operator_issue_is_accepted_by_the_domain_verifier() {
    let signer = signer();
    let user = user_unsigned(&signer, 77, 500, 0x0000_0000_0000_7000);
    let cert = signer.sign_user_cert(&user).unwrap();

    let identity =
        verify_federated_cert(&DalekEd25519, &cert, &registry(&signer), 10, None, None).unwrap();
    assert_eq!(identity.roads_uid, 500);
    assert_eq!(identity.serial_id, 77);
    assert_ne!(identity.mapped_local_uid & r9_rbac::FEDERATED_UID_HIGH_BIT, 0);
    assert_eq!(identity.effective_claims_mask, 0x0000_0000_0000_3000);

    let gateway = UnsignedRoadsCert::new_domain_gateway(
        1,
        1,
        100,
        78,
        signer.roads_hash,
        crypto::noise_ik::X25519.pubkey_from_secret(&[0x22u8; 32]),
    )
    .unwrap();
    let gateway_cert = signer.sign_gateway_cert(&gateway).unwrap();
    let gateway_identity =
        verify_domain_gateway(&DalekEd25519, &gateway_cert, &registry(&signer), 10, None, None)
            .unwrap();
    assert_eq!(gateway_identity.serial_id, 78);

    let mut authority = cert;
    authority.cert_flags |= CertFlags::AUTHORITY;
    authority.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
    assert_eq!(
        verify_federated_cert(&DalekEd25519, &authority, &registry(&signer), 10, None, None),
        Err(FederationError::AuthorityFlagForbidden)
    );
}

#[test]
fn pop_registry_activates_and_sweeps_before_the_crl_publishes() {
    let signer = signer();
    let mut registry = PopRegistry::new();
    let master = user_unsigned(&signer, 90, 600, 0x0003);
    let (_, record) = signer.enroll_cert(&mut registry, &master, 5_000).unwrap();
    let proof = PopProofRecord {
        serial_id: record.serial_id,
        principal_uid: record.master_roads_uid,
        proven_x25519_pub: record.expected_x25519_pub,
        handshake_epoch: 1,
    };
    let active = registry.verify_and_activate_pop(&proof, 1_000).unwrap();
    assert_eq!(active.state, roadssrv::SerialLifecycle::Active);

    let pairwise = user_unsigned(&signer, 91, 0, 0);
    signer.enroll_pairwise_cert(&mut registry, 600, &pairwise, 1_000).unwrap();
    let pairwise_2 = user_unsigned(&signer, 92, 0, 0);
    signer.enroll_pairwise_cert(&mut registry, 600, &pairwise_2, 1_000).unwrap();
    assert_eq!(registry.collect_all_serials_for_uid_revocation(600), vec![90, 91, 92]);

    let expired = user_unsigned(&signer, 93, 700, 0x0003);
    signer.enroll_cert(&mut registry, &expired, 500).unwrap();
    assert_eq!(registry.sweep_expired_pending_pop(501), vec![93]);

    let mut crl = CrlPublisher::new(signer.ca_kid, signer.roads_hash);
    for serial in registry.collect_all_serials_for_uid_revocation(600) {
        crl.revoke_serial(serial);
    }
    crl.revoke_uid(600);
    crl.revoke_serial(93);
    let published = signer.sign_crl(&mut crl);
    let verified = CrlPublisher::verify(
        &DalekEd25519,
        &published.bytes,
        &signer.roads_hash,
        1,
        &signer.ca_pub,
    )
    .unwrap();
    assert!(verified.serials.contains(90));
    assert!(verified.serials.contains(91));
    assert!(verified.uids.contains(600));
    assert!(verified.serials.contains(93));
    assert!(!verified.uids.contains(700)); // a squatted serial never burns the UID
}

#[test]
fn signed_service_record_roundtrips_and_rejects_tamper() {
    let signer = signer();
    let record = SignedServiceRecord {
        gateway_cert_serial: 78,
        required_roads_claims: 0x0003,
        published_epoch: 1,
        expires_epoch: 100,
        port: 564,
        roads_domain_hash: signer.roads_hash,
        member_domain_hash: crypto::cert::hash_auth_domain("acme.r9"),
        gateway_node_id: crypto::noise_ik::node_id_from_pubkey(
            &crypto::noise_ik::X25519.pubkey_from_secret(&[0x22u8; 32]),
        ),
        res_class: "gpu".to_owned(),
        res_instance: "spot-infer".to_owned(),
        dial_endpoint: "tcp!edge.acme.com!564".to_owned(),
        tags: "venus,24G".to_owned(),
        ed25519_sig: [0u8; 64],
    };
    let signed = signer.sign_service_record(record.clone()).unwrap();
    let raw = signed.to_bytes().unwrap();
    assert_eq!(raw.len(), SERVICE_REC_LEN);
    let verified = SignedServiceRecord::verify_from_bytes(
        &DalekEd25519,
        &signer.ca_pub,
        &signer.roads_hash,
        &raw,
    )
    .unwrap();
    assert_eq!(verified.res_class, "gpu");
    assert_eq!(verified.required_roads_claims, 0x0003);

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
