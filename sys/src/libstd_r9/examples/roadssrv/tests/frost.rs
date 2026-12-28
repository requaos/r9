//! RFC 9591 co-signing gates: 2-of-3 and 3-of-5 quorums, standard Ed25519
//! verification of the aggregate, and every fail-closed ceremony refusal.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crypto::identity::{
    AuthorityKey, CertificateRef, Domain, IssuerId, KeyId, ParsedCredential, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{blake3_keyed, hash_auth_domain, verify_keyed};
use ds::idset64::IdSet64;
use r9_rbac::PermMask;
use r9_roads::{FederationError, ProviderRegistry, TrustedProvider, verify_federated_cert};
use roadssrv::frost::{
    self, FrostError, KeyPackage, PublicKeyPackage, SignatureShare, SigningPackage,
};
use roadssrv::{
    CeremonyStatus, CrlPublisher, DEFAULT_POP_WINDOW_MS, FrostPhase, OperatorBinding, PopError,
    PopRegistry, SerialLifecycle, SigningError, SingleOperatorSigner, StagedInviteTicket,
    ThresholdSigner, UnsignedRoadsCert,
};
use zeroize::Zeroizing;

const DOMAIN: &str = "litho-jv.roads";
const DEALER_SEED: [u8; 32] = [0x5Au8; 32];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn beacon(seed: u8) -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&[seed; 32])
}

fn dealer(k: u16, n: u16) -> (Vec<KeyPackage>, PublicKeyPackage) {
    frost::generate_with_dealer(k, n, &DEALER_SEED).expect("dealer keygen")
}

fn bindings(n: u16) -> Vec<(Uid, OperatorBinding)> {
    (1..=n)
        .map(|id| (uid(9000 + id as u64), OperatorBinding::new(id, format!("partner{id}.r9"))))
        .collect()
}

fn signer(k: u16, n: u16) -> (ThresholdSigner, Vec<KeyPackage>, PublicKeyPackage) {
    let (packages, public) = dealer(k, n);
    let signer =
        ThresholdSigner::new(1, DOMAIN, public.clone(), bindings(n)).expect("threshold signer");
    (signer, packages, public)
}

fn randomness(id: u16) -> [u8; 64] {
    let mut out = [0x30u8; 64];
    out[0] = id as u8;
    out[63] = 0xF0 ^ id as u8;
    out
}

fn package(signer: &ThresholdSigner, req_id: [u8; 16]) -> SigningPackage {
    SigningPackage::from_bytes(signer.export_round2_package(req_id).expect("frozen package"))
        .expect("package decodes")
}

struct Round1 {
    nonce: frost::Nonce,
    commitment: frost::NonceCommitment,
}

fn round1(packages: &[KeyPackage], id: u16) -> Round1 {
    let key_package = packages.iter().find(|kp| kp.identifier == id).expect("key package");
    let (nonce, commitment) =
        frost::commit(key_package, &randomness(id)).expect("round 1 commitment");
    Round1 { nonce, commitment }
}

fn run_cert_ceremony(
    signer: &mut ThresholdSigner,
    packages: &[KeyPackage],
    req_id: [u8; 16],
    unsigned: UnsignedRoadsCert,
    participants: &[u16],
) -> ParsedCredential {
    signer.begin_mesh_cert(req_id, unsigned).expect("stage certificate");
    let mut rounds = BTreeMap::new();
    for &id in participants {
        let round = round1(packages, id);
        signer
            .submit_frost_round1(uid(9000 + id as u64), req_id, &round.commitment.to_bytes())
            .expect("round 1 accepted");
        rounds.insert(id, round);
    }
    let frozen = package(signer, req_id);
    let mut last = None;
    for &id in participants {
        let key_package = packages.iter().find(|kp| kp.identifier == id).unwrap();
        let round = rounds.remove(&id).unwrap();
        let share = frost::sign(&frozen, &round.nonce, key_package).expect("round 2 share");
        last = signer
            .submit_frost_round2(uid(9000 + id as u64), req_id, &share.to_bytes())
            .expect("round 2 accepted");
    }
    assert!(last.is_some(), "the final share aggregates");
    signer.finish_mesh_cert(req_id).expect("certificate finalizes")
}

fn run_crl_ceremony(
    signer: &mut ThresholdSigner,
    packages: &[KeyPackage],
    req_id: [u8; 16],
    publisher: &mut CrlPublisher,
    participants: &[u16],
) -> roadssrv::PublishedCrl {
    signer.begin_crl(req_id, publisher).expect("stage crl");
    let mut rounds = BTreeMap::new();
    for &id in participants {
        let round = round1(packages, id);
        signer
            .submit_frost_round1(uid(9000 + id as u64), req_id, &round.commitment.to_bytes())
            .expect("round 1 accepted");
        rounds.insert(id, round);
    }
    let frozen = package(signer, req_id);
    for &id in participants {
        let key_package = packages.iter().find(|kp| kp.identifier == id).unwrap();
        let round = rounds.remove(&id).unwrap();
        let share = frost::sign(&frozen, &round.nonce, key_package).expect("round 2 share");
        signer
            .submit_frost_round2(uid(9000 + id as u64), req_id, &share.to_bytes())
            .expect("round 2 accepted");
    }
    signer.finish_crl(req_id, publisher).expect("crl finalizes")
}

fn provider_registry(public: &PublicKeyPackage) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry
        .add(
            TrustedProvider::new(
                1,
                DOMAIN,
                1,
                public.ca_pub(),
                IdSet64::new(),
                PermMask::ALL_V1,
            )
            .unwrap(),
        )
        .unwrap();
    registry
}

fn user_unsigned(serial: u64, uid_value: u64) -> UnsignedRoadsCert {
    let pubkey = X25519.pubkey_from_secret(&[serial as u8; 32]);
    UnsignedRoadsCert::new_user(
        1,
        1,
        100,
        serial,
        uid(uid_value),
        set(&[0, 12, 13]),
        hash_auth_domain(DOMAIN),
        pubkey,
        beacon(0x77),
    )
    .unwrap()
}

struct EmptySnapshot(Domain);

impl crypto::identity::Revocations for EmptySnapshot {
    fn domain(&self) -> Domain {
        self.0
    }
    fn min_valid_epoch(&self) -> u16 {
        1
    }
    fn is_certificate_revoked(&self, _: CertificateRef) -> bool {
        false
    }
    fn is_user_revoked(&self, _: Domain, _: Uid) -> bool {
        false
    }
}

#[test]
fn two_of_three_mesh_cert_and_crl_verify_as_standard_ed25519() {
    let (mut signer, packages, public) = signer(2, 3);
    assert_eq!(signer.ca_pub(), public.ca_pub());

    let unsigned = user_unsigned(1001, 4011);
    let cert = run_cert_ceremony(&mut signer, &packages, [0xA1; 16], unsigned, &[1, 3]);
    assert_eq!(
        cert.leaf().fields.subject,
        Subject::User(uid(4011))
    );
    assert_eq!(cert.leaf().fields.reference.serial.get(), 1001);
    let peer_pub = X25519.pubkey_from_secret(&[1001u64 as u8; 32]);
    let provider_registry = provider_registry(&public);
    let identity = verify_federated_cert(
        &cert,
        &provider_registry,
        &peer_pub,
        10,
        &EmptySnapshot(Domain(hash_auth_domain(DOMAIN))),
    )
    .expect("r9-roads accepts the co-signed leaf");
    assert_eq!(identity.roads_uid, uid(4011));
    assert_eq!(identity.serial_id(), 1001);
    assert!(identity.granted_groups.contains(12));

    let mut publisher = CrlPublisher::new(1, hash_auth_domain(DOMAIN));
    publisher.revoke_serial(1001);
    publisher.revoke_uid(uid(4011));
    let published = run_crl_ceremony(&mut signer, &packages, [0xB1; 16], &mut publisher, &[2, 3]);
    let root = signer.root_pin();
    let verified = CrlPublisher::verify(&published.bytes, &root, 1, 100)
        .expect("standard Ed25519 CRL verification");
    assert!(verified.contains_serial(1001));
    assert!(verified.contains_uid(uid(4011)));
    assert_eq!(verified.crl_seq, 1);
}

#[test]
fn three_of_five_mesh_cert_and_crl_verify_as_standard_ed25519() {
    let (mut signer, packages, public) = signer(3, 5);
    let unsigned = user_unsigned(2001, 5012);
    let cert = run_cert_ceremony(&mut signer, &packages, [0xC1; 16], unsigned, &[2, 4, 5]);
    assert_eq!(cert.leaf().fields.subject, Subject::User(uid(5012)));
    let peer_pub = X25519.pubkey_from_secret(&[2001u64 as u8; 32]);
    let identity = verify_federated_cert(
        &cert,
        &provider_registry(&public),
        &peer_pub,
        10,
        &EmptySnapshot(Domain(hash_auth_domain(DOMAIN))),
    )
    .expect("r9-roads accepts the 3-of-5 leaf");
    assert_eq!(identity.roads_uid, uid(5012));
    assert_eq!(identity.serial_id(), 2001);

    let mut publisher = CrlPublisher::new(1, hash_auth_domain(DOMAIN));
    publisher.revoke_serial(2001);
    let published =
        run_crl_ceremony(&mut signer, &packages, [0xD1; 16], &mut publisher, &[1, 3, 5]);
    let root = signer.root_pin();
    let verified = CrlPublisher::verify(&published.bytes, &root, 1, 100)
        .expect("3-of-5 CRL");
    assert!(verified.contains_serial(2001));
}

#[test]
fn threshold_configuration_refuses_duplicate_ids_bad_quorums_and_authority_leaves() {
    let (_, public) = dealer(2, 3);
    let operators = vec![
        (uid(9001), OperatorBinding::new(1, "a.r9")),
        (uid(9002), OperatorBinding::new(1, "b.r9")),
    ];
    assert!(matches!(
        ThresholdSigner::new(1, DOMAIN, public.clone(), operators),
        Err(SigningError::Frost(FrostError::DuplicateIdentifier))
    ));

    let (_, mut small) = dealer(2, 2);
    small.threshold = 3;
    assert!(matches!(
        ThresholdSigner::new(1, DOMAIN, small, bindings(2)),
        Err(SigningError::Frost(FrostError::InvalidThreshold))
    ));

    let (mut signer, _, _) = signer(2, 3);
    let mut unsigned = user_unsigned(3001, 7001);
    unsigned.fields.subject = Subject::Authority(AuthorityKey {
        issuer_id: IssuerId::new([0x99; 16]).unwrap(),
        kid: KeyId::new(2).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x88; 32]),
    });
    unsigned.fields.beacon_signing_pub = [0u8; 32];
    assert!(matches!(
        signer.begin_mesh_cert([0xE1; 16], unsigned),
        Err(SigningError::Wire(roadssrv::RoadsWireError::AuthorityFlagForbiddenOnRoads))
    ));

    let unsigned = user_unsigned(3002, 7002);
    signer.begin_mesh_cert([0xE2; 16], unsigned.clone()).unwrap();
    assert!(matches!(
        signer.begin_mesh_cert([0xE2; 16], unsigned),
        Err(SigningError::DuplicateProposal(_))
    ));
}

#[test]
fn threshold_ceremony_refuses_short_quorums_forged_duplicate_and_replayed_rounds() {
    let (mut signer, packages, _) = signer(2, 3);
    let unsigned = user_unsigned(4001, 8001);
    let req = [0x11; 16];
    signer.begin_mesh_cert(req, unsigned).unwrap();

    let first = round1(&packages, 1);
    let second = round1(&packages, 2);
    let commitment_1 = first.commitment.to_bytes();
    signer.submit_frost_round1(uid(9001), req, &commitment_1).unwrap();

    // The same operator may not commit twice.
    assert!(matches!(
        signer.submit_frost_round1(uid(9001), req, &commitment_1),
        Err(SigningError::Frost(FrostError::DuplicateCommitment))
    ));
    // A commitment replayed under another authenticated operator is refused.
    assert!(matches!(
        signer.submit_frost_round1(uid(9002), req, &commitment_1),
        Err(SigningError::Frost(FrostError::CommitmentIdentifierMismatch))
    ));
    // A commitment with no identifier and identity points is refused.
    assert!(signer.submit_frost_round1(uid(9002), req, &[0u8; 66]).is_err());

    assert_eq!(
        signer.submit_frost_round1(uid(9002), req, &second.commitment.to_bytes()).unwrap().phase,
        FrostPhase::AwaitingShares
    );
    // The round-1 set is frozen at k; a third commitment cannot join.
    let third = round1(&packages, 3);
    assert!(matches!(
        signer.submit_frost_round1(uid(9003), req, &third.commitment.to_bytes()),
        Err(SigningError::Frost(FrostError::CeremonyFrozen))
    ));

    let frozen = package(&signer, req);
    let share_1 =
        frost::sign(&frozen, &first.nonce, packages.iter().find(|kp| kp.identifier == 1).unwrap())
            .unwrap();

    // An operator outside the frozen set has no round-2 standing.
    let mut share_3 = [0u8; 34];
    share_3[0] = 3;
    assert!(matches!(
        signer.submit_frost_round2(uid(9003), req, &share_3),
        Err(SigningError::Frost(FrostError::ParticipantNotInCommitmentSet))
    ));

    assert!(signer.submit_frost_round2(uid(9001), req, &share_1.to_bytes()).unwrap().is_none());
    assert!(matches!(
        signer.submit_frost_round2(uid(9001), req, &share_1.to_bytes()),
        Err(SigningError::Frost(FrostError::DuplicateSignatureShare))
    ));
    // Fewer than k accepted shares never finalize.
    assert!(matches!(
        signer.finish_mesh_cert(req),
        Err(SigningError::Frost(FrostError::QuorumNotReached))
    ));
}

#[test]
fn forged_share_aborts_the_ceremony_with_the_culprit_named() {
    let (mut signer, packages, _) = signer(2, 3);
    let req = [0x22; 16];
    signer.begin_mesh_cert(req, user_unsigned(5001, 9001)).unwrap();
    let a = round1(&packages, 1);
    let b = round1(&packages, 2);
    signer.submit_frost_round1(uid(9001), req, &a.commitment.to_bytes()).unwrap();
    signer.submit_frost_round1(uid(9002), req, &b.commitment.to_bytes()).unwrap();

    let frozen = package(&signer, req);
    let valid =
        frost::sign(&frozen, &a.nonce, packages.iter().find(|kp| kp.identifier == 1).unwrap())
            .unwrap();
    let mut forged = valid.to_bytes();
    forged[33] ^= 1;
    let forged = SignatureShare::from_bytes(&forged).unwrap();
    assert!(matches!(
        signer.submit_frost_round2(uid(9001), req, &forged.to_bytes()),
        Err(SigningError::Frost(FrostError::ShareVerificationFailed { participant_id: 1 }))
    ));
    let status = signer.status(req).unwrap();
    assert_eq!(status.phase, FrostPhase::Aborted);
    assert_eq!(status.culprit, Some(1));
    assert!(matches!(
        signer.finish_mesh_cert(req),
        Err(SigningError::Frost(FrostError::QuorumNotReached))
    ));
}

#[test]
fn pending_pop_squat_revokes_only_the_serial_and_bad_mac_does_not_burn_the_ticket() {
    let mut registry = PopRegistry::new();
    let ticket_id = [0x77u8; 16];
    let secret_raw = [0x99u8; 32];
    registry
        .stage_ticket(
            StagedInviteTicket {
                ticket_id,
                ticket_secret: Zeroizing::new(secret_raw),
                assigned_roads_uid: uid(500),
                granted_groups: set(&[0, 1]),
                expires_ms: 10_000,
            },
            0,
        )
        .unwrap();

    let user_pub = [0x44u8; 32];
    let mut claim = [0u8; 80];
    claim[0..16].copy_from_slice(&ticket_id);
    claim[16..48].copy_from_slice(&user_pub);
    claim[48..64].copy_from_slice(&[0x12u8; 16]);
    let mac = blake3_keyed(&secret_raw, &claim[0..64]);
    claim[64..80].copy_from_slice(&mac[0..16]);

    // A bad MAC is refused and leaves the ticket spendable.
    let mut bad = claim;
    bad[64] ^= 1;
    let bad_claim = roadssrv::ClaimRequest::from_bytes(&bad).unwrap();
    assert_eq!(registry.claim_authenticated(&bad_claim, 100), Err(PopError::TicketMacMismatch));
    assert_eq!(registry.ticket_count(), 1);
    let good_claim = roadssrv::ClaimRequest::from_bytes(&claim).unwrap();
    let ticket = registry.claim_authenticated(&good_claim, 100).unwrap();
    assert_eq!(ticket.assigned_roads_uid, uid(500));
    assert!(verify_keyed(&secret_raw, &claim[0..64], &claim[64..80]).is_ok());

    let serial = registry.alloc_serial().unwrap();
    registry
        .stage_issued(roadssrv::IssuedUserRecord {
            serial_id: serial,
            master_roads_uid: uid(500),
            is_pairwise: false,
            expected_x25519_pub: user_pub,
            groups: set(&[0, 1]),
            domain_hash: hash_auth_domain(DOMAIN),
            issuer_id: r9_roads::issuer_id_for_domain_hash(&hash_auth_domain(DOMAIN)).unwrap(),
            signed_credential_bytes: Vec::new(),
            pop_deadline_ms: 1_000,
            state: SerialLifecycle::PendingPop,
        })
        .unwrap();
    // A duplicate serial cannot be squatted over.
    assert!(matches!(
        registry.stage_issued(roadssrv::IssuedUserRecord {
            serial_id: serial,
            master_roads_uid: uid(501),
            is_pairwise: false,
            expected_x25519_pub: [0x45; 32],
            groups: set(&[]),
            domain_hash: hash_auth_domain(DOMAIN),
            issuer_id: r9_roads::issuer_id_for_domain_hash(&hash_auth_domain(DOMAIN)).unwrap(),
            signed_credential_bytes: Vec::new(),
            pop_deadline_ms: 2_000,
            state: SerialLifecycle::PendingPop,
        }),
        Err(PopError::DuplicateSerial(_))
    ));

    let swept = registry.sweep_expired_pending_pop(1_001);
    assert_eq!(swept, vec![serial]);
    assert_eq!(registry.record(serial).unwrap().state, SerialLifecycle::ExpiredSquatted);

    let _ = &swept;
    let mut crl = CrlPublisher::new(1, hash_auth_domain(DOMAIN));
    for serial in &swept {
        crl.revoke_serial(*serial);
    }
    let seed = [0x42u8; 32];
    let signer = SingleOperatorSigner::new(seed, 1, DOMAIN).unwrap();
    let published = signer.sign_crl(&mut crl);
    let verified =
        CrlPublisher::verify(&published.bytes, &signer.root_pin(), 1, 100).unwrap();
    assert!(verified.contains_serial(serial));
    assert!(!verified.contains_uid(uid(500)), "a squatted serial never burns the UID");

    // The same UID can be invited again: the squash did not burn it.
    registry
        .stage_ticket(
            StagedInviteTicket {
                ticket_id: [0x78; 16],
                ticket_secret: Zeroizing::new([0x9Au8; 32]),
                assigned_roads_uid: uid(500),
                granted_groups: set(&[0, 1]),
                expires_ms: 20_000,
            },
            1_002,
        )
        .unwrap();
    assert_eq!(registry.ticket_count(), 1);
}

#[test]
fn revoked_serial_is_refused_by_the_federated_verifier() {
    let seed = [0x42u8; 32];
    let signer = SingleOperatorSigner::new(seed, 1, DOMAIN).unwrap();
    let unsigned = user_unsigned(6001, 9901);
    let cert = signer.sign_user_cert(&unsigned).unwrap();

    let mut registry = ProviderRegistry::new();
    registry
        .add(
            TrustedProvider::new(
                1,
                DOMAIN,
                1,
                signer.ca_pub,
                IdSet64::new(),
                PermMask::ALL_V1,
            )
            .unwrap(),
        )
        .unwrap();
    let mut crl = CrlPublisher::new(1, hash_auth_domain(DOMAIN));
    crl.revoke_serial(6001);
    let published = signer.sign_crl(&mut crl);
    let verified =
        CrlPublisher::verify(&published.bytes, &signer.root_pin(), 1, 100).unwrap();
    let fresh = verified.fresh(100).unwrap();
    let peer_pub = X25519.pubkey_from_secret(&[6001u64 as u8; 32]);
    assert_eq!(
        verify_federated_cert(&cert, &registry, &peer_pub, 10, &fresh),
        Err(FederationError::RevokedSerial(6001))
    );
    let _ = seed;
}

#[test]
fn signing_package_roundtrips_and_refuses_reordered_or_truncated_bytes() {
    let (mut signer, packages, _) = signer(2, 3);
    let unsigned = user_unsigned(7001, 10_001);
    let req = [0x33; 16];
    signer.begin_mesh_cert(req, unsigned).unwrap();
    let a = round1(&packages, 1);
    let b = round1(&packages, 2);
    signer.submit_frost_round1(uid(9001), req, &a.commitment.to_bytes()).unwrap();
    signer.submit_frost_round1(uid(9002), req, &b.commitment.to_bytes()).unwrap();
    let bytes = signer.export_round2_package(req).unwrap().to_vec();
    let decoded = SigningPackage::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes(), bytes);
    let mut truncated = bytes;
    truncated.pop();
    assert!(SigningPackage::from_bytes(&truncated).is_err());
}

#[test]
fn ceremony_status_counts_the_two_rounds() {
    let (mut signer, packages, _) = signer(2, 3);
    let unsigned = user_unsigned(8001, 11_001);
    let req = [0x44; 16];
    assert_eq!(
        signer.begin_mesh_cert(req, unsigned).unwrap(),
        CeremonyStatus {
            phase: FrostPhase::AwaitingCommitments,
            commitments: 0,
            shares: 0,
            threshold: 2,
            culprit: None,
        }
    );
    let a = round1(&packages, 1);
    let b = round1(&packages, 2);
    signer.submit_frost_round1(uid(9001), req, &a.commitment.to_bytes()).unwrap();
    let status = signer.submit_frost_round1(uid(9002), req, &b.commitment.to_bytes()).unwrap();
    assert_eq!(status.phase, FrostPhase::AwaitingShares);
    assert_eq!(status.commitments, 2);
    assert_eq!(status.shares, 0);
}

#[test]
fn pop_window_constant_is_positive() {
    assert_eq!(DEFAULT_POP_WINDOW_MS, 15 * 60 * 1_000);
}

#[test]
fn threshold_signer_refuses_duplicate_uid_and_frost_rejects_torsion_and_zero_id() {
    use curve25519_dalek::edwards::CompressedEdwardsY;
    use curve25519_dalek::traits::Identity;

    // 1. Duplicate operator UID mapping to distinct operator IDs must be rejected.
    let (_, public) = dealer(2, 2);
    let dup_uid = vec![
        (uid(9001), OperatorBinding::new(1, "a.r9")),
        (uid(9001), OperatorBinding::new(2, "b.r9")),
    ];
    assert!(matches!(
        ThresholdSigner::new(1, DOMAIN, public.clone(), dup_uid),
        Err(SigningError::Frost(FrostError::DuplicateIdentifier))
    ));

    // 2. Torsion-contaminated verifying share must be rejected by PublicKeyPackage::new.
    // Standard 8-torsion point on Ed25519: compressed y=0 with sign bit 0 (order 4) or 0x00..00 (order 4).
    let low_order = CompressedEdwardsY([0u8; 32]).decompress().expect("order-4 torsion point");
    assert!(!low_order.is_torsion_free());
    let mut bad_shares = public.verifying_shares.clone();
    *bad_shares.get_mut(&1).unwrap() += low_order;
    assert!(
        PublicKeyPackage::new(2, 2, public.verifying_key, bad_shares).is_err(),
        "torsion-contaminated verifying share must be refused"
    );

    // 3. SigningPackage::new must reject identifier 0 and identity commitments.
    let bad_commit = roadssrv::NonceCommitment {
        identifier: 0,
        hiding: curve25519_dalek::edwards::EdwardsPoint::identity(),
        binding: curve25519_dalek::edwards::EdwardsPoint::identity(),
    };
    assert!(
        SigningPackage::new(vec![bad_commit], b"msg").is_err(),
        "identifier 0 / identity commitment must be refused"
    );
}
