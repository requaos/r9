//! Fail-closed rejection gates for retired RBAC, identity, and CRL formats.

#![forbid(unsafe_code)]

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    Certificate, CredentialError, ParsedCredential, VerifiedCrl as CanonicalVerifiedCrl,
};
use crypto::mac::Blake3;
use domctl::rbac_compile::{CompileError, compile_nix_to_ir};
use perm_suites::fixture::*;
use r9_rbac::wire::{self, section_layout};
use r9_rbac::{GROUP_LIMITS, RbacError, body_digest, decode_and_verify};
use roadssrv::CrlPublisher;

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

#[test]
fn canonical_policy_rejects_old_magics_versions_labels_and_directory() {
    let authority = DomainAuthority::lab();
    let image = lab_policy_bytes(&authority, 1, true);
    assert_eq!(&image[..8], b"R9RBAC\0\0");
    assert_eq!(&image[8..10], &[0, 0]);

    let directory = authority.verified_directory();
    let pin = authority.root_pin();
    let decode =
        |raw: &[u8]| decode_and_verify(&DalekEd25519, raw, &pin.domain.0, 1, 1, &pin, &directory);
    assert!(decode(&image).is_ok());

    for magic in [b"R9RBAC01", b"R9RBAC02"] {
        let mut raw = image.clone();
        raw[..8].copy_from_slice(magic);
        assert_eq!(decode(&raw).unwrap_err(), RbacError::BadMagicOrVersion);
    }
    for version in [1u16, 2] {
        let mut raw = image.clone();
        raw[8..10].copy_from_slice(&version.to_le_bytes());
        assert_eq!(decode(&raw).unwrap_err(), RbacError::BadMagicOrVersion);
    }
    let mut reserved = image.clone();
    reserved[12..16].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(decode(&reserved).unwrap_err(), RbacError::ReservedBitsSet);
    let mut nonzero_zero = image.clone();
    nonzero_zero[86] = 1;
    assert_eq!(decode(&nonzero_zero).unwrap_err(), RbacError::ReservedBitsSet);

    let mut old_sig_label = image.clone();
    let signature = DalekEd25519.sign(&authority.seed, b"r9 rbac hdr sig", &old_sig_label[..144]);
    old_sig_label[144..208].copy_from_slice(&signature);
    assert_eq!(decode(&old_sig_label).unwrap_err(), RbacError::InvalidSignature);

    let mut old_body_label = image.clone();
    let mut hasher = Blake3::new();
    hasher.update(b"r9 rbac body v1");
    hasher.update(&old_body_label[208..]);
    old_body_label[112..144].copy_from_slice(&hasher.finalize());
    let signature = DalekEd25519.sign(&authority.seed, wire::SIG_LABEL, &old_body_label[..144]);
    old_body_label[144..208].copy_from_slice(&signature);
    assert_eq!(decode(&old_body_label).unwrap_err(), RbacError::BodyDigestMismatch);

    let layout = section_layout(
        le32(&image, 48),
        le32(&image, 52),
        le32(&image, 56),
        le32(&image, 60),
        le32(&image, 64),
        le32(&image, 68),
        le32(&image, 72),
        le32(&image, 76),
        le32(&image, 80),
    )
    .expect("canonical section layout");
    let mut old_group_magic = image.clone();
    old_group_magic[layout.arena.start..layout.arena.start + 8].copy_from_slice(b"R9GROUP1");
    let digest = body_digest(&old_group_magic[208..]);
    old_group_magic[112..144].copy_from_slice(&digest);
    let signature = DalekEd25519.sign(&authority.seed, wire::SIG_LABEL, &old_group_magic[..144]);
    old_group_magic[144..208].copy_from_slice(&signature);
    assert_eq!(decode(&old_group_magic).unwrap_err(), RbacError::InvalidDirectory);

    let mut old_directory = *authority.directory_signature();
    old_directory[4] = 2;
    assert_eq!(
        VerifiedDirectory::verify(
            &old_directory,
            authority.directory_body(),
            &pin,
            authority.directory_sequence(),
        )
        .err()
        .expect("old directory version must reject"),
        directory::Error::Unsupported
    );
    let mut bad_reserved = *authority.directory_signature();
    bad_reserved[5] = 1;
    assert_eq!(
        VerifiedDirectory::verify(
            &bad_reserved,
            authority.directory_body(),
            &pin,
            authority.directory_sequence(),
        )
        .err()
        .expect("nonzero reserved directory byte must reject"),
        directory::Error::InvalidHeader
    );
}

#[test]
fn canonical_credentials_crls_and_sets_reject_old_formats() {
    let authority = DomainAuthority::lab();
    let credential = authority.credential("larry").to_bytes().expect("canonical credential");
    assert_eq!(&credential[..8], b"R9CRED\0\0");
    assert_eq!(&credential[16..20], b"R9MC");
    assert_eq!(credential[16 + 4], 0);

    let mut old_credential = credential.clone();
    old_credential[..8].copy_from_slice(b"R9CRED02");
    assert_eq!(
        ParsedCredential::from_bytes(&old_credential)
            .err()
            .expect("old credential magic must reject"),
        CredentialError::Unsupported
    );

    let mut old_cert_version = credential.clone();
    old_cert_version[16 + 4] = 2;
    assert_eq!(
        ParsedCredential::from_bytes(&old_cert_version)
            .err()
            .expect("old certificate version byte must reject"),
        CredentialError::Unsupported
    );
    assert!(Certificate::from_bytes(&[0u8; 152]).is_err());

    let crl = authority.initial_crl.clone();
    assert_eq!(&crl[..8], b"R9CRL\0\0\0");
    assert!(CanonicalVerifiedCrl::verify(&crl, &authority.root_pin(), PARTNER_NOW_SEC).is_ok());
    let mut old_magic = crl.clone();
    old_magic[..8].copy_from_slice(b"R9CRL002");
    assert!(
        CanonicalVerifiedCrl::verify(&old_magic, &authority.root_pin(), PARTNER_NOW_SEC).is_err()
    );
    assert!(CrlPublisher::verify(&old_magic, &authority.root_pin(), 1, PARTNER_NOW_SEC).is_err());
    let mut legacy_crl = vec![0u8; 144];
    legacy_crl[..4].copy_from_slice(b"R9CR");
    legacy_crl[4] = 1;
    assert!(
        CanonicalVerifiedCrl::verify(&legacy_crl, &authority.root_pin(), PARTNER_NOW_SEC).is_err()
    );

    let groups = set(&[DEV_GID, ALICE_ORIGIN_GID]);
    let len = groups.encoded_len().expect("set length");
    let mut frame = vec![0u8; len];
    groups.encode_into(&mut frame).expect("canonical set encodes");
    assert!(r9_rbac::membership::writer::IdSet64::decode_exact(&frame, GROUP_LIMITS).is_ok());
    frame[..8].copy_from_slice(b"R9IDSET1");
    assert!(r9_rbac::membership::writer::IdSet64::decode_exact(&frame, GROUP_LIMITS).is_err());
}

#[test]
fn compiler_rejects_retired_masks_labels_and_numeric_policy_seq() {
    for source in [
        r#"{ mesh.rbac = { groups64 = { dev = 0; }; }; }"#,
        r#"{ mesh.rbac.roles.dev.groups64 = [ "dev" ]; }"#,
        r#"{ mesh.rbac.roadsProviders."partner.r9" = { slot = 1; allowedGroups64Ceiling = [ "dev" ]; }; }"#,
        r#"{ mesh.rbac.roadsProviders."partner.r9" = { slot = 1; claimRoleMap = { "16" = [ "dev" ]; }; }; }"#,
    ] {
        assert!(
            matches!(
                compile_nix_to_ir("acme.r9", source, None),
                Err(CompileError::RemovedField(_))
            ),
            "retired field must be rejected: {source}"
        );
    }
    let numeric_seq = r#"{ mesh.rbac = { policySeq = 7; }; }"#;
    assert!(matches!(
        compile_nix_to_ir("acme.r9", numeric_seq, None),
        Err(CompileError::InvalidPolicySeq(_))
    ));
}
