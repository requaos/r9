//! Host pins for delegated `MeshCert` chain verification and the 184-byte
//! authority record (`docs/cert-verify-chain-design.md` §§2–3).

#![forbid(unsafe_code)]

use crypto::cert::{
    AuthorityDirectory, CertError, CertFlags, CrlChecker, DalekEd25519, Ed25519Signer,
    IssuerTrustAnchor, MESH_CERT_VERSION, MeshCert, RoaringSet, SIGNED_CRL_HDR_LEN,
    SignedCrlHeader, VerifiedChainOutcome, authority_binding_id, decode_delegated_auth_record,
    encode_delegated_auth_record, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

const ROOT_SEED: [u8; 32] = [0x11; 32];
const DAN_SEED: [u8; 32] = [0x51; 32];
const MOE_SEED: [u8; 32] = [0x31; 32];
const DOMAIN: &str = "lab.r9";

fn root_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&ROOT_SEED)
}

fn dan_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&DAN_SEED)
}

fn x25519_pub(seed: u8) -> [u8; 32] {
    X25519.pubkey_from_secret(&[seed; 32])
}

struct Crl {
    floor: u16,
    serials: Vec<u32>,
    uids: Vec<u32>,
}

impl Crl {
    fn empty() -> Self {
        Self { floor: 0, serials: Vec::new(), uids: Vec::new() }
    }
}

impl CrlChecker for Crl {
    fn min_valid_epoch(&self) -> u16 {
        self.floor
    }
    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.serials.contains(&serial_id)
    }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.uids.contains(&principal_uid)
    }
}

struct Dir {
    root_kid: u16,
    root_pub: [u8; 32],
    subs: Vec<(u16, MeshCert, [u8; 32])>,
}

impl AuthorityDirectory for Dir {
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
        if issuer_key_id == self.root_kid {
            return Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: self.root_pub });
        }
        self.subs.iter().find(|(kid, _, _)| *kid == issuer_key_id).map(|(_, cert, sign_pub)| {
            IssuerTrustAnchor::DelegatedAuthority { cert: *cert, ed25519_pub: *sign_pub }
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn mint(
    signer_seed: &[u8; 32],
    issuer_kid: u16,
    serial: u32,
    uid: u32,
    flags: u8,
    groups: u64,
    epochs: (u16, u16),
    subject_x25519_pub: [u8; 32],
    authority_sign_pub: Option<&[u8; 32]>,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = epochs.0.to_le_bytes();
    cert.expires_epoch_le = epochs.1.to_le_bytes();
    cert.issuer_key_id_le = issuer_kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOMAIN);
    cert.node_id = match authority_sign_pub {
        Some(sign_pub) => authority_binding_id(&subject_x25519_pub, sign_pub),
        None => node_id_from_pubkey(&subject_x25519_pub),
    };
    cert.static_x25519_pub = subject_x25519_pub;
    cert.sign_in_place(&DalekEd25519, signer_seed);
    cert
}

fn dan_cert(groups: u64, expires: u16) -> MeshCert {
    mint(
        &ROOT_SEED,
        1,
        501,
        1006,
        CertFlags::USER | CertFlags::AUTHORITY,
        groups,
        (1, expires),
        x25519_pub(0x52),
        Some(&dan_pub()),
    )
}

fn dan_dir(groups: u64, expires: u16) -> Dir {
    Dir {
        root_kid: 1,
        root_pub: root_pub(),
        subs: vec![(501, dan_cert(groups, expires), dan_pub())],
    }
}

#[test]
fn delegated_chain_reports_ancestry() {
    let worker = mint(
        &DAN_SEED,
        501,
        701,
        1099,
        CertFlags::NODE | CertFlags::USER,
        0x01,
        (2, 50),
        x25519_pub(0x99),
        None,
    );
    let outcome = worker
        .verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dan_dir(0x2F, 100),
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            Some(&x25519_pub(0x99)),
        )
        .expect("worker chain verifies");
    assert_eq!(
        outcome,
        VerifiedChainOutcome {
            principal_uid: 1099,
            leaf_serial: 701,
            delegated_parent_serial: 501,
            delegated_parent_uid: 1006,
            effective_groups_mask: 0x01,
            effective_expires_epoch: 50,
            chain_depth: 2,
        }
    );
}

#[test]
fn effective_expiry_is_the_chain_minimum() {
    let worker = mint(
        &DAN_SEED,
        501,
        701,
        1099,
        CertFlags::NODE | CertFlags::USER,
        0x01,
        (2, 50),
        x25519_pub(0x99),
        None,
    );
    let outcome = worker
        .verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dan_dir(0x2F, 40),
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        )
        .expect("worker chain verifies");
    assert_eq!(outcome.effective_expires_epoch, 40);
}

#[test]
fn root_signed_leaf_has_no_delegated_parent() {
    let leaf =
        mint(&ROOT_SEED, 1, 7, 1001, CertFlags::NODE, 0x03, (1, 100), x25519_pub(0x33), None);
    let outcome = leaf
        .verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &Dir { root_kid: 1, root_pub: root_pub(), subs: Vec::new() },
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            Some(&x25519_pub(0x33)),
        )
        .expect("root-signed leaf verifies");
    assert_eq!(outcome.delegated_parent_serial, 0);
    assert_eq!(outcome.delegated_parent_uid, 0);
    assert_eq!(outcome.chain_depth, 1);
}

#[test]
fn non_authority_parent_is_refused() {
    let moe = mint(
        &ROOT_SEED,
        1,
        103,
        1003,
        CertFlags::NODE | CertFlags::USER,
        0x03,
        (1, 100),
        x25519_pub(0x32),
        None,
    );
    let eve = mint(
        &MOE_SEED,
        103,
        999,
        1005,
        CertFlags::NODE | CertFlags::USER,
        0xFFFF,
        (1, 100),
        x25519_pub(0x55),
        None,
    );
    let dir = Dir {
        root_kid: 1,
        root_pub: root_pub(),
        subs: vec![(103, moe, DalekEd25519.pubkey_from_seed(&MOE_SEED))],
    };
    assert_eq!(
        eve.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dir,
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::MissingRequiredRole(CertFlags::AUTHORITY))
    );
}

#[test]
fn group_mask_escalation_is_refused() {
    let leaf = mint(
        &DAN_SEED,
        501,
        702,
        1100,
        CertFlags::NODE | CertFlags::USER,
        0x0010 | 0x0020,
        (1, 100),
        x25519_pub(0x77),
        None,
    );
    assert_eq!(
        leaf.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dan_dir(0x0010, 100),
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::GroupMaskEscalation { requested: 0x0030, allowed: 0x0010 })
    );
}

#[test]
fn delegated_subdelegation_is_refused() {
    let rogue = mint(
        &DAN_SEED,
        501,
        703,
        1101,
        CertFlags::NODE | CertFlags::AUTHORITY,
        0x01,
        (1, 100),
        x25519_pub(0x78),
        Some(&[0x79; 32]),
    );
    assert_eq!(
        rogue.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dan_dir(0x2F, 100),
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::SubDelegationForbidden { depth: 1 })
    );
}

#[test]
fn revoking_the_delegating_authority_cuts_the_chain() {
    let worker = mint(
        &DAN_SEED,
        501,
        701,
        1099,
        CertFlags::NODE | CertFlags::USER,
        0x01,
        (1, 100),
        x25519_pub(0x99),
        None,
    );
    let crl = Crl { floor: 1, serials: vec![501], uids: Vec::new() };
    assert_eq!(
        worker.verify_chain(
            &DalekEd25519,
            &crl,
            &dan_dir(0x2F, 100),
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::RevokedSerial(501))
    );
}

#[test]
fn substituting_the_authority_signing_key_is_refused() {
    let worker = mint(
        &DAN_SEED,
        501,
        701,
        1099,
        CertFlags::NODE | CertFlags::USER,
        0x01,
        (1, 100),
        x25519_pub(0x99),
        None,
    );
    let dir = Dir {
        root_kid: 1,
        root_pub: root_pub(),
        subs: vec![(501, dan_cert(0x2F, 100), [0xAA; 32])],
    };
    assert_eq!(
        worker.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dir,
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::AuthoritySigningKeyBindingMismatch)
    );
}

#[test]
fn unknown_issuer_is_refused() {
    let leaf =
        mint(&DAN_SEED, 501, 701, 1099, CertFlags::NODE, 0x01, (1, 100), x25519_pub(0x99), None);
    let empty = Dir { root_kid: 1, root_pub: root_pub(), subs: Vec::new() };
    assert_eq!(
        leaf.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &empty,
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::UnknownIssuerKey(501))
    );
}

#[test]
fn an_issuer_cycle_is_refused() {
    let sub = mint(
        &DAN_SEED,
        501,
        501,
        1006,
        CertFlags::USER | CertFlags::AUTHORITY,
        0x2F,
        (1, 100),
        x25519_pub(0x52),
        Some(&dan_pub()),
    );
    let leaf =
        mint(&DAN_SEED, 501, 701, 1099, CertFlags::NODE, 0x01, (1, 100), x25519_pub(0x99), None);
    let dir = Dir { root_kid: 1, root_pub: root_pub(), subs: vec![(501, sub, dan_pub())] };
    assert_eq!(
        leaf.verify_chain(
            &DalekEd25519,
            &Crl::empty(),
            &dir,
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE,
            10,
            None,
        ),
        Err(CertError::ChainCycleDetected(501))
    );
}

#[test]
fn delegated_authority_record_round_trips_and_resolves_inline() {
    use crypto::cert::InlineAuthorityDir;

    let cert = dan_cert(0x0010, 100);
    let record = encode_delegated_auth_record(&cert, &dan_pub());
    assert_eq!(record.len(), 184);
    let (decoded, sign_pub) = decode_delegated_auth_record(&record).expect("record decodes");
    assert_eq!(decoded, cert);
    assert_eq!(sign_pub, dan_pub());

    let dir = InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: root_pub(),
        delegated: Some((501, decoded, sign_pub)),
    };
    assert_eq!(
        dir.resolve_issuer(1),
        Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: root_pub() })
    );
    assert_eq!(
        dir.resolve_issuer(501),
        Some(IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub: dan_pub() })
    );
    assert_eq!(dir.resolve_issuer(7), None);
}

fn crl_bytes(signer_seed: &[u8; 32], kid: u16, seq: u64, serials: &[u32]) -> Vec<u8> {
    let serials_roar = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let uids_roar = RoaringSet::from_values(std::iter::empty::<u32>()).to_bytes();
    let header = SignedCrlHeader::sign(
        &DalekEd25519,
        signer_seed,
        kid,
        seq,
        1,
        &hash_auth_domain(DOMAIN),
        &serials_roar,
        &uids_roar,
    );
    let mut out = Vec::with_capacity(SIGNED_CRL_HDR_LEN + serials_roar.len() + uids_roar.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&serials_roar);
    out.extend_from_slice(&uids_roar);
    out
}

#[test]
fn chained_crl_accepts_root_and_active_delegates_only() {
    let domain = hash_auth_domain(DOMAIN);
    let root_crl = crl_bytes(&ROOT_SEED, 1, 1, &[]);
    let dir = dan_dir(0x2F, 100);

    let (header, _, _) = SignedCrlHeader::decode_and_verify_chained(
        &DalekEd25519,
        &Crl::empty(),
        &dir,
        &root_crl,
        &domain,
        10,
        0,
    )
    .expect("a root-signed CRL verifies");
    assert_eq!(header.issuer_key_id(), 1);

    let delegated_crl = crl_bytes(&DAN_SEED, 501, 2, &[]);
    let (header, _, _) = SignedCrlHeader::decode_and_verify_chained(
        &DalekEd25519,
        &Crl::empty(),
        &dir,
        &delegated_crl,
        &domain,
        10,
        0,
    )
    .expect("an active delegated CRL verifies");
    assert_eq!(header.issuer_key_id(), 501);

    let revoked = Crl { floor: 1, serials: vec![501], uids: Vec::new() };
    assert_eq!(
        SignedCrlHeader::decode_and_verify_chained(
            &DalekEd25519,
            &revoked,
            &dir,
            &delegated_crl,
            &domain,
            10,
            0,
        )
        .err(),
        Some(CertError::UnknownIssuerKey(501))
    );
}

fn worker_under_dan(groups: u64) -> MeshCert {
    mint(
        &DAN_SEED,
        501,
        701,
        1099,
        CertFlags::NODE | CertFlags::USER,
        groups,
        (2, 50),
        x25519_pub(0x99),
        None,
    )
}

fn presented(
    leaf: &MeshCert,
    crl: &Crl,
    root_kid: Option<u16>,
    chain: &[(MeshCert, [u8; 32])],
    dom: &str,
) -> Result<VerifiedChainOutcome, CertError> {
    leaf.verify_presented(
        &DalekEd25519,
        crl,
        root_kid,
        &root_pub(),
        chain,
        &hash_auth_domain(dom),
        CertFlags::NODE,
        10,
        Some(&leaf.static_x25519_pub),
    )
}

#[test]
fn presented_chain_verifies_direct_and_one_level() {
    let direct =
        mint(&ROOT_SEED, 1, 7, 1001, CertFlags::NODE, 0x03, (1, 100), x25519_pub(0x33), None);
    let out = presented(&direct, &Crl::empty(), Some(1), &[], DOMAIN).expect("direct");
    assert_eq!((out.chain_depth, out.delegated_parent_serial), (1, 0));
    let out = presented(&direct, &Crl::empty(), None, &[], DOMAIN).expect("no kid pinned");
    assert_eq!(out.chain_depth, 1);

    let worker = worker_under_dan(0x01);
    let chain = [(dan_cert(0x2F, 100), dan_pub())];
    let out = presented(&worker, &Crl::empty(), Some(1), &chain, DOMAIN).expect("delegated");
    assert_eq!(
        (out.chain_depth, out.delegated_parent_serial, out.delegated_parent_uid),
        (2, 501, 1006)
    );
    assert_eq!(
        presented(&worker, &Crl::empty(), Some(1), &[], DOMAIN),
        Err(CertError::SignatureInvalid),
        "without the presented authority the root does not sign it"
    );
    assert_eq!(
        presented(&worker, &Crl::empty(), None, &chain, DOMAIN),
        Err(CertError::UnknownIssuerKey(501)),
        "a chain needs the root's key id"
    );
}

#[test]
fn presented_chain_checks_every_link() {
    let worker = worker_under_dan(0x01);
    let chain = [(dan_cert(0x2F, 100), dan_pub())];

    let revoked = Crl { floor: 0, serials: vec![501], uids: Vec::new() };
    assert_eq!(
        presented(&worker, &revoked, Some(1), &chain, DOMAIN),
        Err(CertError::RevokedSerial(501))
    );
    let revoked_uid = Crl { floor: 0, serials: Vec::new(), uids: vec![1006] };
    assert_eq!(
        presented(&worker, &revoked_uid, Some(1), &chain, DOMAIN),
        Err(CertError::RevokedPrincipal(1006))
    );
    let expired = [(dan_cert(0x2F, 9), dan_pub())];
    assert_eq!(
        presented(&worker, &Crl::empty(), Some(1), &expired, DOMAIN),
        Err(CertError::Expired { current: 10, expires: 9 })
    );
    assert_eq!(
        presented(&worker, &Crl::empty(), Some(1), &chain, "other.r9"),
        Err(CertError::DomainMismatch)
    );
    let substituted = [(dan_cert(0x2F, 100), DalekEd25519.pubkey_from_seed(&MOE_SEED))];
    assert_eq!(
        presented(&worker, &Crl::empty(), Some(1), &substituted, DOMAIN),
        Err(CertError::AuthoritySigningKeyBindingMismatch)
    );
}

#[test]
fn presented_chain_refuses_a_non_authority_issuer() {
    let moe_pub = DalekEd25519.pubkey_from_seed(&MOE_SEED);
    let moe =
        mint(&ROOT_SEED, 1, 103, 1003, CertFlags::NODE, 0x03, (1, 100), x25519_pub(0x32), None);
    let eve =
        mint(&MOE_SEED, 103, 999, 1005, CertFlags::NODE, 0x01, (1, 100), x25519_pub(0x55), None);
    assert_eq!(
        presented(&eve, &Crl::empty(), Some(1), &[(moe, moe_pub)], DOMAIN),
        Err(CertError::MissingRequiredRole(CertFlags::AUTHORITY))
    );
}

#[test]
fn presented_chain_holds_the_sub_delegation_lock_and_the_length_bound() {
    let sub2_seed = [0x61; 32];
    let sub2_pub = DalekEd25519.pubkey_from_seed(&sub2_seed);
    let sub2 = mint(
        &DAN_SEED,
        501,
        601,
        1201,
        CertFlags::AUTHORITY,
        0x0F,
        (1, 100),
        x25519_pub(0x62),
        Some(&sub2_pub),
    );
    let leaf =
        mint(&sub2_seed, 601, 801, 1301, CertFlags::NODE, 0x01, (1, 100), x25519_pub(0x63), None);
    let two = [(sub2, sub2_pub), (dan_cert(0x2F, 100), dan_pub())];
    assert_eq!(
        presented(&leaf, &Crl::empty(), Some(1), &two, DOMAIN),
        Err(CertError::SubDelegationForbidden { depth: 2 }),
        "a delegate may not mint a delegate"
    );
    let three = [two[0], two[1], two[1]];
    assert_eq!(
        presented(&leaf, &Crl::empty(), Some(1), &three, DOMAIN),
        Err(CertError::ChainDepthExceeded { max_depth: 3 })
    );
}

#[test]
fn presented_chain_refuses_an_unused_authority() {
    let direct =
        mint(&ROOT_SEED, 1, 7, 1001, CertFlags::NODE, 0x03, (1, 100), x25519_pub(0x33), None);
    let chain = [(dan_cert(0x2F, 100), dan_pub())];
    assert_eq!(
        presented(&direct, &Crl::empty(), Some(1), &chain, DOMAIN),
        Err(CertError::UnusedIntermediate)
    );
}
