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
