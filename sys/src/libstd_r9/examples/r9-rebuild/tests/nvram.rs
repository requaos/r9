use std::fs;

use r9_nixcfg::schema::UnlockPolicy;
use r9_rebuild::nvram::{
    DeterministicEntropy, EntropySource, FileBlockStore, HEADER_LEN, KdfParams, MAX_VAULT_PAYLOAD,
    MemoryBlockStore, VaultError, VaultKind, VaultSlot, commit_vault_record,
    deterministic_salt_nonce, read_latest_vault_record, read_latest_vault_record_with_params,
    seal_vault_record_with_params, slot_sequence, unseal_vault_record_with_params,
};

const SECRET: &[u8] = b"correct-horse-glenda-staple";
const CTL: &[u8] = b"key proto=mesh_ca dom=acme.r9 kid=1 pub=8f1c\n\
                     key proto=beacon_sig dom=acme.r9 !signpriv=aa11\n";

fn platform_params() -> KdfParams {
    KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed)
}

fn passphrase_params() -> KdfParams {
    KdfParams::reduced_for_tests(UnlockPolicy::Passphrase)
}

#[test]
fn sealed_record_round_trips_and_lays_out_the_header() {
    let (salt, nonce) = deterministic_salt_nonce(b"record-layout");
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        7,
        UnlockPolicy::PlatformSeed,
        SECRET,
        salt,
        nonce,
        CTL,
        &platform_params(),
    )
    .expect("seal");

    assert_eq!(record.len(), HEADER_LEN + CTL.len());
    assert_eq!(&record[0..8], b"R9NVRAM1");
    assert_eq!(u64::from_le_bytes(record[8..16].try_into().unwrap()), 7);
    assert_eq!(u32::from_le_bytes(record[16..20].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(record[20..24].try_into().unwrap()) as usize,
        CTL.len()
    );
    assert_eq!(&record[24..56], &salt);
    assert_eq!(&record[56..68], &nonce);
    assert_eq!(&record[68..80], &[0u8; 12]);

    let (seq, plaintext) = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &record,
        SECRET,
        &platform_params(),
    )
    .expect("unseal");
    assert_eq!(seq, 7);
    assert_eq!(plaintext.as_slice(), CTL);
}

#[test]
fn operator_sub_vault_uses_its_own_magic_and_offset() {
    let (salt, nonce) = deterministic_salt_nonce(b"operator-layout");
    let record = seal_vault_record_with_params(
        VaultKind::OperatorAuthorityKeys,
        3,
        UnlockPolicy::DualOperator,
        b"operator passphrase",
        salt,
        nonce,
        b"key proto=mesh_ca dom=acme.r9 kid=2 !signpriv=cc22\n",
        &passphrase_params(),
    )
    .expect("seal");
    assert_eq!(&record[0..8], b"R9NVOPR1");
    assert_eq!(VaultKind::OperatorAuthorityKeys.relative_offset(), 0x0010_0000);
}

#[test]
fn every_authenticated_header_field_is_tamper_evident() {
    let (salt, nonce) = deterministic_salt_nonce(b"tamper");
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        9,
        UnlockPolicy::PlatformSeed,
        SECRET,
        salt,
        nonce,
        CTL,
        &platform_params(),
    )
    .expect("seal");

    for offset in [8usize, 16, 20, 24, 56, 68, 80, HEADER_LEN, HEADER_LEN + 3] {
        let mut tampered = record.clone();
        tampered[offset] ^= 0x01;
        let error =
            unseal_vault_record_with_params(VaultKind::PrimaryNodeKeys, &tampered, SECRET, &platform_params())
                .expect_err("tamper must fail");
        assert!(
            matches!(
                error,
                VaultError::AuthenticationFailed
                    | VaultError::ReservedNonZero
                    | VaultError::InvalidLength { .. }
                    | VaultError::InvalidPolicy(_)
            ),
            "offset {offset} produced {error:?}"
        );
    }
}

#[test]
fn wrong_secret_and_wrong_kind_are_rejected() {
    let (salt, nonce) = deterministic_salt_nonce(b"wrong-secret");
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        SECRET,
        salt,
        nonce,
        CTL,
        &platform_params(),
    )
    .expect("seal");

    assert_eq!(
        unseal_vault_record_with_params(
            VaultKind::PrimaryNodeKeys,
            &record,
            b"not-the-secret",
            &platform_params(),
        )
        .expect_err("wrong secret"),
        VaultError::AuthenticationFailed
    );
    assert_eq!(
        unseal_vault_record_with_params(
            VaultKind::OperatorAuthorityKeys,
            &record,
            SECRET,
            &platform_params(),
        )
        .expect_err("wrong kind"),
        VaultError::InvalidMagic
    );
}

#[test]
fn payload_ceiling_is_enforced() {
    let (salt, nonce) = deterministic_salt_nonce(b"ceiling");
    for payload in [Vec::new(), vec![0x41; MAX_VAULT_PAYLOAD + 1]] {
        let error = seal_vault_record_with_params(
            VaultKind::PrimaryNodeKeys,
            1,
            UnlockPolicy::PlatformSeed,
            SECRET,
            salt,
            nonce,
            &payload,
            &platform_params(),
        )
        .expect_err("payload bound");
        assert_eq!(error, VaultError::PayloadTooLarge(payload.len()));
    }
}

#[test]
fn memory_hard_passphrase_kdf_round_trips_and_separates_secrets() {
    let (salt, nonce) = deterministic_salt_nonce(b"memory-hard");
    let params = passphrase_params();
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        4,
        UnlockPolicy::Passphrase,
        b"passphrase one",
        salt,
        nonce,
        CTL,
        &params,
    )
    .expect("seal");

    let (seq, plaintext) = unseal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        &record,
        b"passphrase one",
        &params,
    )
    .expect("unseal");
    assert_eq!(seq, 4);
    assert_eq!(plaintext.as_slice(), CTL);

    assert_eq!(
        unseal_vault_record_with_params(
            VaultKind::PrimaryNodeKeys,
            &record,
            b"passphrase two",
            &params,
        )
        .expect_err("other passphrase"),
        VaultError::AuthenticationFailed
    );
}

#[test]
fn commits_alternate_slots_with_a_strictly_monotonic_epoch() {
    let mut store = MemoryBlockStore::new(4 * 1024 * 1024);
    let mut entropy = DeterministicEntropy::from_label(b"commit-epoch");
    let params = platform_params();

    for expected in 1..=5u64 {
        let seq = commit_vault_record(
            &mut store,
            VaultKind::PrimaryNodeKeys,
            UnlockPolicy::PlatformSeed,
            SECRET,
            CTL,
            &mut entropy,
            &params,
        )
        .expect("commit");
        assert_eq!(seq, expected);
    }

    assert_eq!(slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::A).unwrap(), Some(5));
    assert_eq!(slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::B).unwrap(), Some(4));

    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &params,
    )
    .expect("latest");
    assert_eq!(seq, 5);
    assert_eq!(plaintext.as_slice(), CTL);
}

#[test]
fn a_corrupt_newer_slot_falls_back_to_the_previous_commit() {
    let mut store = MemoryBlockStore::new(4 * 1024 * 1024);
    let mut entropy = DeterministicEntropy::from_label(b"fallback");
    let params = platform_params();

    commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"older payload\n",
        &mut entropy,
        &params,
    )
    .unwrap();
    commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"newer payload\n",
        &mut entropy,
        &params,
    )
    .unwrap();

    // Slot B holds seq 2.  Flip one ciphertext byte through the block store.
    let mut raw = store.data().to_vec();
    let slot_b = 0x0020_0000 + HEADER_LEN;
    raw[slot_b] ^= 0x80;
    let mut broken = MemoryBlockStore::from_bytes(raw);

    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut broken,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &params,
    )
    .expect("older slot still authenticates");
    assert_eq!(seq, 1);
    assert_eq!(plaintext.as_slice(), b"older payload\n");
}

#[test]
fn file_backed_partition_seals_and_unseals() {
    let path = std::env::temp_dir().join(format!(
        "r9-nvram-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::write(&path, []).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(4 * 1024 * 1024).unwrap();
    drop(file);

    let mut store = FileBlockStore::open(path.to_str().unwrap()).expect("open store");
    let mut entropy = DeterministicEntropy::from_label(b"file-store");
    let seq = commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        CTL,
        &mut entropy,
        &platform_params(),
    )
    .expect("commit");
    assert_eq!(seq, 1);
    assert_eq!(store.file_len().unwrap(), 4 * 1024 * 1024);

    let (seq, plaintext) =
        read_latest_vault_record(&mut store, VaultKind::PrimaryNodeKeys, SECRET).expect("read");
    assert_eq!(seq, 1);
    assert_eq!(plaintext.as_slice(), CTL);

    let raw = fs::read(&path).unwrap();
    assert_eq!(&raw[0..8], b"R9NVRAM1");
    assert_eq!(u64::from_le_bytes(raw[8..16].try_into().unwrap()), 1);
    assert_eq!(raw[80..112].len(), 32);

    fs::remove_file(&path).unwrap();
}

#[test]
fn commits_into_a_nonzero_store_refuse_a_corrupt_partition() {
    let mut store = MemoryBlockStore::new(4 * 1024 * 1024);
    let params = platform_params();
    let mut entropy = DeterministicEntropy::from_label(b"corrupt");

    // Put a structurally readable but unauthenticated record in slot A.
    let (salt, nonce) = deterministic_salt_nonce(b"forged");
    let forged = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        b"other secret",
        salt,
        nonce,
        CTL,
        &params,
    )
    .unwrap();
    use r9_rebuild::nvram::BlockStore;
    store.write_at(0, &forged).unwrap();

    let error = commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        CTL,
        &mut entropy,
        &params,
    )
    .expect_err("must not overwrite an unauthenticated partition");
    assert!(matches!(
        error,
        VaultError::AuthenticationFailed | VaultError::CorruptOrUninitialized
    ));
}

#[test]
fn deterministic_entropy_is_stable_and_advances() {
    let mut first = DeterministicEntropy::from_label(b"entropy");
    let mut second = DeterministicEntropy::from_label(b"entropy");
    let mut a = [0u8; 44];
    let mut b = [0u8; 44];
    first.fill(&mut a).unwrap();
    second.fill(&mut b).unwrap();
    assert_eq!(a, b);
    let mut c = [0u8; 44];
    first.fill(&mut c).unwrap();
    assert_ne!(a, c);
    assert_eq!(first.counter(), 2);
}

#[test]
fn truncation_and_trailing_bytes_are_rejected() {
    let (salt, nonce) = deterministic_salt_nonce(b"trunc");
    let params = platform_params();
    let record = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        1,
        UnlockPolicy::PlatformSeed,
        SECRET,
        salt,
        nonce,
        CTL,
        &params,
    )
    .unwrap();

    for cut in [0usize, 7, HEADER_LEN - 1, record.len() - 1] {
        assert!(
            unseal_vault_record_with_params(
                VaultKind::PrimaryNodeKeys,
                &record[..cut],
                SECRET,
                &params,
            )
            .is_err(),
            "truncated record at {cut} bytes must fail"
        );
    }

    let mut extended = record.clone();
    extended.push(0x00);
    assert!(
        unseal_vault_record_with_params(
            VaultKind::PrimaryNodeKeys,
            &extended,
            SECRET,
            &params,
        )
        .is_err(),
        "trailing bytes past payload_len must fail"
    );
}

#[test]
fn forged_higher_sequence_cannot_displace_valid_record() {
    use r9_rebuild::nvram::BlockStore;

    let mut store = MemoryBlockStore::new(4 * 1024 * 1024);
    let mut entropy = DeterministicEntropy::from_label(b"forge-seq");
    let params = platform_params();

    commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"authentic\n",
        &mut entropy,
        &params,
    )
    .unwrap();

    let (salt, nonce) = deterministic_salt_nonce(b"forged-slot-b");
    let forged = seal_vault_record_with_params(
        VaultKind::PrimaryNodeKeys,
        999,
        UnlockPolicy::PlatformSeed,
        b"wrong-secret",
        salt,
        nonce,
        b"forged\n",
        &params,
    )
    .unwrap();
    store.write_at(0x0020_0000, &forged).unwrap();

    let (seq, plaintext) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &params,
    )
    .expect("authentic slot A must survive forged slot B");
    assert_eq!(seq, 1);
    assert_eq!(plaintext.as_slice(), b"authentic\n");
}

#[test]
fn primary_and_operator_regions_are_independent() {
    let mut store = MemoryBlockStore::new(4 * 1024 * 1024);
    let mut entropy = DeterministicEntropy::from_label(b"regions");
    let platform = platform_params();
    let passphrase = passphrase_params();

    let p_seq = commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::PlatformSeed,
        SECRET,
        b"primary-keys\n",
        &mut entropy,
        &platform,
    )
    .unwrap();
    let o_seq = commit_vault_record(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::DualOperator,
        b"operator-secret",
        b"operator-keys\n",
        &mut entropy,
        &passphrase,
    )
    .unwrap();
    assert_eq!((p_seq, o_seq), (1, 1));

    let (_, p_plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        SECRET,
        &platform,
    )
    .unwrap();
    let (_, o_plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        b"operator-secret",
        &passphrase,
    )
    .unwrap();
    assert_eq!(p_plain.as_slice(), b"primary-keys\n");
    assert_eq!(o_plain.as_slice(), b"operator-keys\n");
}
