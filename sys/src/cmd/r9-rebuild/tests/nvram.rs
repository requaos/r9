#![forbid(unsafe_code)]

use r9_nixcfg::schema::UnlockPolicy;
use r9_rebuild::nvram::{
    AAD_LEN, DeterministicEntropy, EntropySource, HEADER_LEN, KdfParams, MAX_VAULT_PAYLOAD,
    VaultError, VaultKind, derive_vault_capability, policy_from_code, policy_to_code,
    seal_vault_record, seal_vault_record_with_params, unseal_vault_record,
    unseal_vault_record_with_params,
};
use zeroize::Zeroizing;

const SECRET: &[u8] = b"correct-horse-glenda-staple";
const SALT: [u8; 32] = [0x42; 32];
const NONCE: [u8; 12] = [0x19; 12];
const PAYLOAD: &[u8] = b"key proto=mesh_ca dom=acme.r9 kid=1 pub=8f1c\n";

// Deterministic PlatformSeed vector sealed with the production KDF path.
const KNOWN_ANSWER_HEX: &str = "52394e5652414d310700000000000000020000002d0000004242424242424242424242424242424242424242424242424242424242424242191919191919191919191919000000000000000000000000cba5f0b2b7106023062a7aa3c20127dfec1e6a64dfb1ea21e842fa239a6339c119238bb0330e5d7b4e2dd24bb4f73d5b298a2c9d1bb9a34e5d3cc249d0af26ab5d627755a8cd5a0a15e21d7619";

fn reduced(policy: UnlockPolicy) -> KdfParams {
    KdfParams::reduced_for_tests(policy)
}

fn seal_reduced(kind: VaultKind, tx_seq: u64, policy: UnlockPolicy, secret: &[u8]) -> Vec<u8> {
    seal_vault_record_with_params(
        kind,
        tx_seq,
        policy,
        secret,
        SALT,
        NONCE,
        PAYLOAD,
        &reduced(policy),
    )
    .unwrap()
}

#[test]
fn every_policy_and_vault_kind_round_trips() {
    for kind in [VaultKind::PrimaryNodeKeys, VaultKind::OperatorAuthorityKeys] {
        for policy in [
            UnlockPolicy::Passphrase,
            UnlockPolicy::PlatformSeed,
            UnlockPolicy::Ephemeral,
            UnlockPolicy::DualOperator,
        ] {
            let record = seal_reduced(kind, 7, policy, SECRET);
            let (seq, plaintext) =
                unseal_vault_record_with_params(kind, &record, SECRET, &reduced(policy)).unwrap();
            assert_eq!(seq, 7);
            assert_eq!(&plaintext[..], PAYLOAD);
            assert_eq!(policy_from_code(policy_to_code(policy)).unwrap(), policy);
        }
    }
}

#[test]
fn deterministic_known_answer_vector() {
    let record = seal_vault_record(
        VaultKind::PrimaryNodeKeys,
        7,
        UnlockPolicy::PlatformSeed,
        SECRET,
        SALT,
        NONCE,
        PAYLOAD,
    )
    .unwrap();
    let hex: String = record.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, KNOWN_ANSWER_HEX);
    let (seq, plaintext) =
        unseal_vault_record(VaultKind::PrimaryNodeKeys, &record, SECRET).unwrap();
    assert_eq!(seq, 7);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn wrong_secret_is_an_authentication_failure() {
    let record = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let err = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &record,
        b"wrong-secret",
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(err, VaultError::AuthenticationFailed);
}

#[test]
fn tampered_aad_and_ciphertext_are_rejected_before_plaintext() {
    let base = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let params = reduced(UnlockPolicy::PlatformSeed);

    for (name, offset) in
        [("sequence", 8), ("salt", 24), ("nonce", 56), ("mac", AAD_LEN), ("ciphertext", HEADER_LEN)]
    {
        let mut tampered = base.clone();
        tampered[offset] ^= 1;
        let err =
            unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &tampered, SECRET, &params)
                .unwrap_err();
        assert_eq!(
            err,
            VaultError::AuthenticationFailed,
            "tampered {name} must fail authentication"
        );
    }

    let mut policy_tampered = base.clone();
    policy_tampered[16..20].copy_from_slice(&policy_to_code(UnlockPolicy::Ephemeral).to_le_bytes());
    let err = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &policy_tampered,
        SECRET,
        &params,
    )
    .unwrap_err();
    assert_eq!(err, VaultError::AuthenticationFailed);
}

#[test]
fn empty_maximum_and_oversized_payloads() {
    let empty = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        SECRET,
        SALT,
        NONCE,
        b"",
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(empty, VaultError::PayloadTooLarge(0));

    let maximum = vec![0x5a; MAX_VAULT_PAYLOAD];
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        SECRET,
        SALT,
        NONCE,
        &maximum,
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    let (_, plaintext) = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &record,
        SECRET,
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(&plaintext[..], maximum.as_slice());

    let oversized = vec![0u8; MAX_VAULT_PAYLOAD + 1];
    let err = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        SECRET,
        SALT,
        NONCE,
        &oversized,
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(err, VaultError::PayloadTooLarge(MAX_VAULT_PAYLOAD + 1));
}

#[test]
fn truncation_and_trailing_bytes_are_rejected() {
    let record = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let params = reduced(UnlockPolicy::PlatformSeed);

    for length in [0, 1, HEADER_LEN - 1, HEADER_LEN, record.len() - 1] {
        let err = unseal_vault_record_with_params(
            VaultKind::PrimaryNodeKeys,
            &record[..length],
            SECRET,
            &params,
        )
        .unwrap_err();
        assert!(matches!(err, VaultError::InvalidLength { .. }), "length {length}: {err:?}");
    }

    let mut trailing = record.clone();
    trailing.push(0);
    let err =
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &trailing, SECRET, &params)
            .unwrap_err();
    assert!(matches!(err, VaultError::InvalidLength { .. }));
}

#[test]
fn bad_magic_unknown_policy_reserved_and_lengths_are_rejected() {
    let record = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let params = reduced(UnlockPolicy::PlatformSeed);

    let mut bad_magic = record.clone();
    bad_magic[0] ^= 1;
    assert_eq!(
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &bad_magic, SECRET, &params)
            .unwrap_err(),
        VaultError::InvalidMagic
    );

    let mut bad_policy = record.clone();
    bad_policy[16..20].copy_from_slice(&99u32.to_le_bytes());
    assert_eq!(
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &bad_policy, SECRET, &params)
            .unwrap_err(),
        VaultError::InvalidPolicy(99)
    );

    let mut reserved = record.clone();
    reserved[68] = 1;
    assert_eq!(
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &reserved, SECRET, &params)
            .unwrap_err(),
        VaultError::ReservedNonZero
    );

    let mut zero_length = record.clone();
    zero_length[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &zero_length, SECRET, &params)
            .unwrap_err(),
        VaultError::InvalidLength { .. }
    ));

    let mut too_long = record.clone();
    too_long[20..24].copy_from_slice(&((MAX_VAULT_PAYLOAD + 1) as u32).to_le_bytes());
    assert!(matches!(
        unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &too_long, SECRET, &params)
            .unwrap_err(),
        VaultError::InvalidLength { .. }
    ));
}

#[test]
fn wrong_vault_magic_is_rejected() {
    let record = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let err = unseal_vault_record_with_params(
        VaultKind::OperatorAuthorityKeys,
        &record,
        SECRET,
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(err, VaultError::InvalidMagic);
}

#[test]
fn key_derivation_is_deterministic_and_domain_separated() {
    let params = reduced(UnlockPolicy::PlatformSeed);
    let primary = derive_vault_capability(
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        &SALT,
        &params,
    )
    .unwrap();
    let primary_again = derive_vault_capability(
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        &SALT,
        &params,
    )
    .unwrap();
    assert_eq!(primary.seal(b"tag"), primary_again.seal(b"tag"));

    let operator = derive_vault_capability(
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        &SALT,
        &params,
    )
    .unwrap();
    assert_ne!(primary.seal(b"tag"), operator.seal(b"tag"));

    let ephemeral = derive_vault_capability(
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::Ephemeral,
        SECRET,
        &SALT,
        &params,
    )
    .unwrap();
    assert_ne!(primary.seal(b"tag"), ephemeral.seal(b"tag"));
}

#[test]
fn deterministic_entropy_is_reproducible_and_domain_separated() {
    let mut first = DeterministicEntropy::from_label(b"primary");
    let mut second = DeterministicEntropy::from_label(b"primary");
    let mut other = DeterministicEntropy::from_label(b"operator");
    let mut a = [0u8; 44];
    let mut b = [0u8; 44];
    let mut c = [0u8; 44];
    first.fill(&mut a).unwrap();
    second.fill(&mut b).unwrap();
    other.fill(&mut c).unwrap();
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(first.counter(), 1);
}

#[test]
fn kdf_parameters_reject_impossible_shapes() {
    assert!(
        KdfParams { memory_blocks: 0, passes: 1, block_len: 4096, memory_hard: true }
            .validate()
            .is_err()
    );
    assert!(
        KdfParams { memory_blocks: 4096, passes: 3, block_len: 4096, memory_hard: true }
            .validate()
            .is_ok()
    );
    assert!(
        KdfParams { memory_blocks: 1, passes: 1, block_len: 4096, memory_hard: false }
            .validate()
            .is_err()
    );
}

#[test]
fn production_passphrase_parameters_round_trip_once() {
    // One production-parameter vector; the sponge is intentionally expensive.
    let record = seal_vault_record(
        VaultKind::PrimaryNodeKeys,
        3,
        UnlockPolicy::Passphrase,
        SECRET,
        SALT,
        NONCE,
        PAYLOAD,
    )
    .unwrap();
    let (seq, plaintext) =
        unseal_vault_record(VaultKind::PrimaryNodeKeys, &record, SECRET).unwrap();
    assert_eq!(seq, 3);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn plaintext_is_zeroized_on_drop() {
    let record = seal_reduced(VaultKind::PrimaryNodeKeys, 1, UnlockPolicy::PlatformSeed, SECRET);
    let (_, plaintext) = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &record,
        SECRET,
        &reduced(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    let _: Zeroizing<Vec<u8>> = plaintext;
}

use r9_rebuild::nvram::{
    BlockStore, DeterministicEntropy as AbEntropy, MemoryBlockStore, VaultSlot,
    commit_vault_record, read_latest_vault_record_with_params, slot_offset, slot_sequence,
};

fn store() -> MemoryBlockStore {
    MemoryBlockStore::new(4 * 1024 * 1024)
}

fn ab_params(policy: UnlockPolicy) -> KdfParams {
    KdfParams::reduced_for_tests(policy)
}

fn ab_commit(
    store: &mut MemoryBlockStore,
    kind: VaultKind,
    policy: UnlockPolicy,
    secret: &[u8],
    payload: &[u8],
    entropy: &mut AbEntropy,
) -> Result<u64, VaultError> {
    commit_vault_record(store, kind, policy, secret, payload, entropy, &ab_params(policy))
}

#[test]
fn empty_store_initializes_slot_a() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"empty");
    let seq = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(
        slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::A).unwrap(),
        Some(1)
    );
    assert_eq!(slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::B).unwrap(), None);
    let (read_seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(read_seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn commit_order_is_a_then_b_then_a() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"abab");
    for expected in 1..=3 {
        let seq = ab_commit(
            &mut store,
            VaultKind::PrimaryNodeKeys,
            UnlockPolicy::PlatformSeed,
            SECRET,
            PAYLOAD,
            &mut entropy,
        )
        .unwrap();
        assert_eq!(seq, expected);
    }
    assert_eq!(
        slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::A).unwrap(),
        Some(3)
    );
    assert_eq!(
        slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::B).unwrap(),
        Some(2)
    );
    let (seq, _) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 3);
}

#[test]
fn corrupt_newest_slot_falls_back_to_the_older_valid_slot() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"fallback");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"second",
        &mut entropy,
    )
    .unwrap();
    let b_offset = slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::B);
    store.write_at(b_offset, &[0u8; HEADER_LEN]).unwrap();
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);

    let seq = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"third",
        &mut entropy,
    )
    .unwrap();
    assert_eq!(seq, 2);
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 2);
    assert_eq!(&plaintext[..], b"third");
}

#[test]
fn read_failure_on_newest_slot_falls_back_to_older_slot() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"read-fallback");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"second",
        &mut entropy,
    )
    .unwrap();
    store.inject_read_failure(slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::B));
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn both_slots_invalid_are_rejected_and_not_overwritten() {
    let mut store = store();
    for slot in [VaultSlot::A, VaultSlot::B] {
        store.write_at(slot_offset(VaultKind::PrimaryNodeKeys, slot), &[0xaa; HEADER_LEN]).unwrap();
    }
    let err = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(err, VaultError::CorruptOrUninitialized);
    let mut entropy = AbEntropy::from_label(b"invalid");
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap_err();
    assert_eq!(err, VaultError::CorruptOrUninitialized);
}

#[test]
fn forged_sequence_cannot_displace_a_valid_record() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"forged");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    let forged = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        100,
        UnlockPolicy::PlatformSeed,
        b"different-secret",
        SALT,
        NONCE,
        PAYLOAD,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    store.write_at(slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::B), &forged).unwrap();
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);

    let seq = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"after-forged",
        &mut entropy,
    )
    .unwrap();
    assert_eq!(seq, 2);
    assert_eq!(
        slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::B).unwrap(),
        Some(2)
    );
}

#[test]
fn write_failure_preserves_the_previous_record() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"write-fail");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    store.inject_write_failure(slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::B));
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"new",
        &mut entropy,
    )
    .unwrap_err();
    assert!(matches!(err, VaultError::Io(_)));
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn sync_failure_preserves_the_previous_record() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"sync-fail");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    store.inject_sync_failure();
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"new",
        &mut entropy,
    )
    .unwrap_err();
    assert!(matches!(err, VaultError::Io(_)));
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn readback_mismatch_preserves_the_previous_record() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"readback-fail");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    store.inject_readback_corruption(slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::B));
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"new",
        &mut entropy,
    )
    .unwrap_err();
    assert_eq!(err, VaultError::ReadBackMismatch);
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn wrong_secret_is_rejected_by_read_and_commit() {
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"wrong-secret");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        PAYLOAD,
        &mut entropy,
    )
    .unwrap();
    let err = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        b"wrong",
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap_err();
    assert_eq!(err, VaultError::AuthenticationFailed);
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        b"wrong",
        b"new",
        &mut entropy,
    )
    .unwrap_err();
    assert_eq!(err, VaultError::AuthenticationFailed);
    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(&plaintext[..], PAYLOAD);
}

#[test]
fn sequence_overflow_is_refused() {
    let mut store = store();
    let max_record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        u64::MAX,
        UnlockPolicy::PlatformSeed,
        SECRET,
        SALT,
        NONCE,
        PAYLOAD,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    store.write_at(slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::A), &max_record).unwrap();
    let mut entropy = AbEntropy::from_label(b"overflow");
    let err = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"new",
        &mut entropy,
    )
    .unwrap_err();
    assert_eq!(err, VaultError::SequenceOverflow);
}

#[test]
fn primary_and_operator_regions_are_independent() {
    assert_eq!(
        slot_offset(VaultKind::OperatorAuthorityKeys, VaultSlot::A)
            - slot_offset(VaultKind::PrimaryNodeKeys, VaultSlot::A),
        0x0010_0000
    );
    let mut store = store();
    let mut entropy = AbEntropy::from_label(b"independent");
    ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"primary",
        &mut entropy,
    )
    .unwrap();
    ab_commit(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::PlatformSeed,
        b"operator-secret",
        b"operator",
        &mut entropy,
    )
    .unwrap();
    let (primary_seq, primary) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    let (operator_seq, operator) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        b"operator-secret",
        &ab_params(UnlockPolicy::PlatformSeed),
    )
    .unwrap();
    assert_eq!(primary_seq, 1);
    assert_eq!(operator_seq, 1);
    assert_eq!(&primary[..], b"primary");
    assert_eq!(&operator[..], b"operator");

    let primary_seq = ab_commit(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"primary-2",
        &mut entropy,
    )
    .unwrap();
    assert_eq!(primary_seq, 2);
    assert_eq!(
        slot_sequence(&mut store, VaultKind::OperatorAuthorityKeys, VaultSlot::A).unwrap(),
        Some(1)
    );
}
