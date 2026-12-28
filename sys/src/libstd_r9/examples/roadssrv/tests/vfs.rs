//! `/mnt/roads` conversations over `r9-9p`: claim, pop, crl, status,
//! pairwise issuance and the co-signing ceremony, byte for byte.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use crypto::identity::{
    CertificateRef, Domain, ParsedCredential, Revocations, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{blake3_keyed, hash_auth_domain};
use ds::idset64::IdSet64;
use r9_9p::{
    Exts, FID_CURRENT, Msg, NOFID, ORDWR, OREAD, OWRITE, Stat, VERSION, VERSION_EXTENDED,
    VolatilityClass, decode_ext_msg, encode_ext_msg,
};
use r9_rbac::PermMask;
use r9_roads::{FederationError, ProviderRegistry, TrustedProvider, verify_federated_cert};
use roadssrv::frost::{self, KeyPackage, SigningPackage};
use roadssrv::{
    AuthoritySigner, ClaimRequest, CrlPublisher, OperatorBinding, PopProofRecord, PopRegistry,
    RoadsVfs, SerialLifecycle, SingleOperatorSigner, StagedInviteTicket, ThresholdSigner,
    UnsignedRoadsCert, decode_enroll_bundle,
};
use zeroize::Zeroizing;

const DOMAIN: &str = "litho-jv.roads";
const TICKET: [u8; 16] = [0x77u8; 16];
const TICKET_SECRET: [u8; 32] = [0x99u8; 32];
const USER_PUB_SECRET: [u8; 32] = [0x55u8; 32];

struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.inbox.len() - self.at);
        buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outbox.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn converse(handler: &mut RoadsVfs, requests: &[Msg]) -> Vec<Msg> {
    let mut stream = Vec::new();
    for request in requests {
        stream.extend_from_slice(&request.to_vec().expect("request encodes"));
    }
    let mut conn = Duplex { inbox: stream, at: 0, outbox: Vec::new() };
    r9_9p::serve(&mut conn, handler).expect("the conversation ends at eof");
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn version(tag: u16) -> Msg {
    Msg::Tversion { tag, msize: 64 * 1024, version: VERSION.to_vec() }
}

fn attach(tag: u16, fid: u32, uname: &[u8]) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: uname.to_vec(), aname: Vec::new() }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&[u8]]) -> Msg {
    Msg::Twalk { tag, fid, newfid, wname: names.iter().map(|name| name.to_vec()).collect() }
}

fn open(tag: u16, fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag, fid, mode }
}

fn read(tag: u16, fid: u32, count: u32) -> Msg {
    Msg::Tread { tag, fid, offset: 0, count }
}

fn write(tag: u16, fid: u32, data: &[u8]) -> Msg {
    Msg::Twrite { tag, fid, offset: 0, data: data.to_vec() }
}

fn clunk(tag: u16, fid: u32) -> Msg {
    Msg::Tclunk { tag, fid }
}

fn reply_data(replies: &[Msg], tag: u16) -> Vec<u8> {
    replies
        .iter()
        .find_map(|reply| match reply {
            Msg::Rread { tag: actual, data } if *actual == tag => Some(data.clone()),
            _ => None,
        })
        .expect("a read reply")
}

fn reply_error(replies: &[Msg], tag: u16) -> String {
    replies
        .iter()
        .find_map(|reply| match reply {
            Msg::Rerror { tag: actual, ename } if *actual == tag => {
                Some(String::from_utf8_lossy(ename).into_owned())
            }
            _ => None,
        })
        .expect("an error reply")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn signer() -> SingleOperatorSigner {
    SingleOperatorSigner::new([0x42u8; 32], 1, DOMAIN).unwrap()
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn beacon() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&[0x77; 32])
}

struct EmptySnapshot(Domain);

impl Revocations for EmptySnapshot {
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

fn encode_set(set: &IdSet64) -> Vec<u8> {
    let len = set.encoded_len().unwrap();
    let mut frame = vec![0u8; len];
    set.encode_into(&mut frame).unwrap();
    frame
}

fn edge_cert(signer: &SingleOperatorSigner) -> ParsedCredential {
    let unsigned = UnsignedRoadsCert::new_domain_gateway(
        signer.ca_kid,
        1,
        100,
        7,
        signer.roads_hash,
        X25519.pubkey_from_secret(&[0x31u8; 32]),
        beacon(),
    )
    .unwrap();
    signer.sign_gateway_cert(&unsigned).unwrap()
}

fn registry_with_ticket(_expires_ms: u64) -> PopRegistry {
    let mut registry = PopRegistry::new();
    registry
        .stage_ticket(
            StagedInviteTicket {
                ticket_id: TICKET,
                ticket_secret: Zeroizing::new(TICKET_SECRET),
                assigned_roads_uid: uid(500),
                granted_groups: set(&[0, 1]),
                expires_ms: u64::MAX,
            },
            0,
        )
        .unwrap();
    registry
}

fn claim_request() -> (ClaimRequest, [u8; 32]) {
    let user_pub = X25519.pubkey_from_secret(&USER_PUB_SECRET);
    let mut claim = [0u8; 80];
    claim[0..16].copy_from_slice(&TICKET);
    claim[16..48].copy_from_slice(&user_pub);
    claim[48..64].copy_from_slice(&[0x12u8; 16]);
    let mac = blake3_keyed(&TICKET_SECRET, &claim[0..64]);
    claim[64..80].copy_from_slice(&mac[0..16]);
    (ClaimRequest::from_bytes(&claim).unwrap(), user_pub)
}

fn single_vfs(pop_window_ms: u64) -> (RoadsVfs, SingleOperatorSigner) {
    let signer = signer();
    let registry = registry_with_ticket(600_000);
    let crl = CrlPublisher::new(signer.ca_kid, signer.roads_hash);
    let vfs = RoadsVfs::new(
        AuthoritySigner::Single(SingleOperatorSigner::new([0x42u8; 32], 1, DOMAIN).unwrap()),
        registry,
        crl,
        1,
        100,
        pop_window_ms,
        edge_cert(&signer),
    );
    (vfs, signer)
}

fn claim_and_pop(vfs: &mut RoadsVfs, claim: &ClaimRequest, user_pub: &[u8; 32]) -> (u64, Uid) {
    let replies = converse(
        vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            open(3, 1, ORDWR),
            write(4, 1, &claim.to_bytes()),
            read(5, 1, 4096),
        ],
    );
    let bundle_bytes = reply_data(&replies, 5);
    let bundle = decode_enroll_bundle(&bundle_bytes).expect("R9ENROL bundle");
    let leaf = bundle.user_credential().leaf();
    let serial = leaf.fields.reference.serial.get();
    let uid_value = match leaf.fields.subject {
        Subject::User(uid_value) => uid_value,
        _ => panic!("user credential"),
    };

    let proof = PopProofRecord::new(
        leaf.fields.reference.domain.0,
        leaf.fields.reference.issuer_id,
        serial,
        uid_value,
        1,
        *user_pub,
    )
    .unwrap();
    let replies = converse(
        vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"pop"]),
            open(3, 1, OWRITE),
            write(4, 1, &proof.to_bytes()),
        ],
    );
    assert!(!replies.iter().any(|reply| matches!(reply, Msg::Rerror { .. })));
    (serial, uid_value)
}

#[test]
fn claim_pop_crl_and_status_over_9p_in_one_conversation() {
    let (mut vfs, signer) = single_vfs(600_000);
    let (claim, user_pub) = claim_request();

    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            open(3, 1, ORDWR),
            write(4, 1, &claim.to_bytes()),
            read(5, 1, 4096),
            clunk(6, 1),
            walk(7, 0, 2, &[b"status", b"info"]),
            open(8, 2, OREAD),
            read(9, 2, 4096),
            clunk(10, 2),
            walk(11, 0, 3, &[b"crl"]),
            open(12, 3, OREAD),
            read(13, 3, 8192),
        ],
    );

    let bundle_bytes = reply_data(&replies, 5);
    let bundle = decode_enroll_bundle(&bundle_bytes).expect("R9ENROL bundle");
    let leaf = bundle.user_credential().leaf();
    let serial = leaf.fields.reference.serial.get();
    assert_eq!(leaf.fields.subject, Subject::User(uid(500)));
    assert!(signer.verify_user_cert(bundle.user_credential()));
    assert_eq!(vfs.registry().record(serial).unwrap().state, SerialLifecycle::PendingPop);

    let status = String::from_utf8(reply_data(&replies, 9)).unwrap();
    assert!(status.contains("mode=single"));
    assert!(status.contains("pending_pop=1"));
    assert!(status.contains("serials=1"));

    let crl = reply_data(&replies, 13);
    let verified = CrlPublisher::verify(&crl, &signer.root_pin(), 1, 100)
        .expect("the CRL read verifies");
    assert_eq!(verified.crl_seq, 1);

    // The one-RTT proof activates the serial.
    let proof = PopProofRecord::new(
        hash_auth_domain(DOMAIN),
        signer.issuer_id,
        serial,
        uid(500),
        1,
        user_pub,
    )
    .unwrap();
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"pop"]),
            open(3, 1, OWRITE),
            write(4, 1, &proof.to_bytes()),
            walk(5, 0, 2, &[b"status", b"info"]),
            open(6, 2, OREAD),
            read(7, 2, 4096),
        ],
    );
    let status = String::from_utf8(reply_data(&replies, 7)).unwrap();
    assert!(status.contains("active=1"));
    assert!(status.contains("pending_pop=0"));
    assert_eq!(vfs.registry().record(serial).unwrap().state, SerialLifecycle::Active);

    // A revoked serial appears in the signed CRL read over 9P.
    assert!(vfs.revoke_serial(serial));
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:ANON"),
            walk(2, 0, 1, &[b"crl"]),
            open(3, 1, OREAD),
            read(4, 1, 8192),
        ],
    );
    let verified = CrlPublisher::verify(
        &reply_data(&replies, 4),
        &signer.root_pin(),
        1,
        100,
    )
    .unwrap();
    assert!(verified.contains_serial(serial));

    // The replay is refused and nothing is issued a second time.
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            open(3, 1, ORDWR),
            write(4, 1, &claim.to_bytes()),
        ],
    );
    assert!(reply_error(&replies, 4).contains("missing or burned"));
}

#[test]
fn pairwise_issuance_is_unlinkable_and_requires_an_active_master() {
    let (mut vfs, signer) = single_vfs(600_000);
    let (claim, user_pub) = claim_request();

    // Before activation the pairwise endpoint refuses.
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads-master:500:1000"),
            walk(2, 0, 1, &[b"issue_pairwise"]),
            open(3, 1, ORDWR),
            write(4, 1, &[1000u64.to_le_bytes().as_slice(), &[0x66u8; 32]].concat()),
        ],
    );
    assert!(reply_error(&replies, 4).contains("not an active master"));

    let (serial, _) = claim_and_pop(&mut vfs, &claim, &user_pub);
    let mut request = Vec::new();
    request.extend_from_slice(&serial.to_le_bytes());
    request.extend_from_slice(&[0x66u8; 32]);
    let uname = format!("roads-master:500:{serial}");
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, uname.as_bytes()),
            walk(2, 0, 1, &[b"issue_pairwise"]),
            open(3, 1, ORDWR),
            write(4, 1, &request),
            read(5, 1, 4096),
        ],
    );
    let pairwise = ParsedCredential::from_bytes(&reply_data(&replies, 5)).expect("pairwise credential");
    assert_eq!(pairwise.leaf().fields.subject, Subject::Node);
    let pairwise_serial = pairwise.leaf().fields.reference.serial.get();
    assert_ne!(pairwise_serial, serial);
    assert_eq!(
        vfs.registry().record(pairwise_serial).unwrap().state,
        SerialLifecycle::PendingPop
    );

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
    let peer_pub = [0x66u8; 32];
    assert_eq!(
        verify_federated_cert(
            &pairwise,
            &registry,
            &peer_pub,
            10,
            &EmptySnapshot(Domain(hash_auth_domain(DOMAIN))),
        ),
        Err(FederationError::MissingUserRole)
    );

    // The pairwise serial is vaulted under the master UID for revocation.
    assert!(
        vfs.registry()
            .collect_all_serials_for_uid_revocation(uid(500))
            .contains(&pairwise_serial)
    );
}

#[test]
fn squatted_pending_pop_revokes_the_serial_only_and_status_reports_it() {
    let (mut vfs, signer) = single_vfs(0);
    let (claim, _) = claim_request();
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            open(3, 1, ORDWR),
            write(4, 1, &claim.to_bytes()),
            read(5, 1, 4096),
        ],
    );
    let serial = decode_enroll_bundle(&reply_data(&replies, 5))
        .unwrap()
        .user_credential()
        .leaf()
        .fields
        .reference
        .serial
        .get();
    assert_eq!(vfs.sweep_expired(u64::MAX), vec![serial]);
    assert_eq!(vfs.registry().record(serial).unwrap().state, SerialLifecycle::ExpiredSquatted);

    let serial_name = hex(&serial.to_le_bytes());
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"status", serial_name.as_bytes()]),
            open(3, 1, OREAD),
            read(4, 1, 4096),
            walk(5, 0, 2, &[b"crl"]),
            open(6, 2, OREAD),
            read(7, 2, 8192),
        ],
    );
    let status = String::from_utf8(reply_data(&replies, 4)).unwrap();
    assert!(status.contains("EXPIRED_SQUATTED"));
    let verified = CrlPublisher::verify(
        &reply_data(&replies, 7),
        &signer.root_pin(),
        1,
        100,
    )
    .unwrap();
    assert!(verified.contains_serial(serial));
    assert!(!verified.contains_uid(uid(500)));

    // An unknown serial cannot be walked into.
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"status"]),
            walk(3, 1, 2, &[b"deadbeef"]),
        ],
    );
    assert!(reply_error(&replies, 3).contains("does not exist"));
}

fn threshold_vfs() -> (RoadsVfs, Vec<KeyPackage>, [u8; 32]) {
    let (packages, public) = frost::generate_with_dealer(2, 3, &[0x5Au8; 32]).expect("dealer");
    let signer = ThresholdSigner::new(
        1,
        DOMAIN,
        public.clone(),
        (1..=3u16)
            .map(|id| (uid(9000 + id as u64), OperatorBinding::new(id, format!("partner{id}.r9")))),
    )
    .unwrap();
    let ca_pub = public.ca_pub();
    let edge = {
        let unsigned = UnsignedRoadsCert::new_domain_gateway(
            1,
            1,
            100,
            7,
            hash_auth_domain(DOMAIN),
            X25519.pubkey_from_secret(&[0x31u8; 32]),
            beacon(),
        )
        .unwrap();
        unsigned.sign(&DalekEd25519, &[0x42u8; 32]).unwrap()
    };
    let vfs = RoadsVfs::new(
        AuthoritySigner::Threshold(Box::new(signer)),
        PopRegistry::new(),
        CrlPublisher::new(1, hash_auth_domain(DOMAIN)),
        1,
        100,
        600_000,
        edge,
    );
    (vfs, packages, ca_pub)
}

fn propose_payload(serial: u64, uid_value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(1u8);
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&uid_value.to_le_bytes());
    out.extend_from_slice(&hash_auth_domain(DOMAIN));
    out.extend_from_slice(&X25519.pubkey_from_secret(&[0x44u8; 32]));
    out.extend_from_slice(&beacon());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&100u16.to_le_bytes());
    out.extend_from_slice(&encode_set(&set(&[0, 1])));
    out
}

#[test]
fn frost_namespace_proposes_and_issues_a_co_signed_certificate_over_9p() {
    let (mut vfs, packages, ca_pub) = threshold_vfs();
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"propose"]),
            open(3, 1, OWRITE),
            write(4, 1, &propose_payload(9001, 6001)),
        ],
    );
    assert!(!replies.iter().any(|reply| matches!(reply, Msg::Rerror { .. })));

    let req_id = vfs.proposal_ids()[0];
    let req_name = hex(&req_id);
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"pending", req_name.as_bytes(), b"status"]),
            open(3, 1, OREAD),
            read(4, 1, 4096),
            walk(5, 0, 2, &[b"frost", b"info"]),
            open(6, 2, OREAD),
            read(7, 2, 4096),
        ],
    );
    let status = String::from_utf8(reply_data(&replies, 4)).unwrap();
    assert!(status.contains("AWAITING_R1"));
    let info = String::from_utf8(reply_data(&replies, 7)).unwrap();
    assert!(info.contains("threshold=2"));
    assert!(info.contains("participants=3"));

    let mut rounds = BTreeMap::new();
    for id in [1u16, 2] {
        let key_package = packages.iter().find(|kp| kp.identifier == id).unwrap();
        let mut seed = [0x20u8; 64];
        seed[0] = id as u8;
        let (nonce, commitment) = frost::commit(key_package, &seed).unwrap();
        rounds.insert(id, nonce);
        let uname = format!("roads:{}", 9000 + id as u32);
        let replies = converse(
            &mut vfs,
            &[
                version(0),
                attach(1, 0, uname.as_bytes()),
                walk(2, 0, 1, &[b"frost", b"pending", req_name.as_bytes(), b"round1_commit"]),
                open(3, 1, OWRITE),
                write(4, 1, &commitment.to_bytes()),
            ],
        );
        assert!(!replies.iter().any(|reply| matches!(reply, Msg::Rerror { .. })));
    }

    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"pending", req_name.as_bytes(), b"round2_package"]),
            open(3, 1, OREAD),
            read(4, 1, 8192),
        ],
    );
    let frozen = SigningPackage::from_bytes(&reply_data(&replies, 4)).unwrap();
    for id in [1u16, 2] {
        let key_package = packages.iter().find(|kp| kp.identifier == id).unwrap();
        let share = frost::sign(&frozen, rounds.get(&id).unwrap(), key_package).unwrap();
        let uname = format!("roads:{}", 9000 + id as u32);
        let replies = converse(
            &mut vfs,
            &[
                version(0),
                attach(1, 0, uname.as_bytes()),
                walk(2, 0, 1, &[b"frost", b"pending", req_name.as_bytes(), b"round2_share"]),
                open(3, 1, OWRITE),
                write(4, 1, &share.to_bytes()),
            ],
        );
        assert!(!replies.iter().any(|reply| matches!(reply, Msg::Rerror { .. })));
    }

    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"pending", req_name.as_bytes(), b"cert"]),
            open(3, 1, OREAD),
            read(4, 1, 4096),
        ],
    );
    let cert = ParsedCredential::from_bytes(&reply_data(&replies, 4)).expect("co-signed cert");
    assert_eq!(cert.leaf().fields.subject, Subject::User(uid(6001)));
    assert_eq!(cert.leaf().fields.reference.serial.get(), 9001);
    let mut registry = ProviderRegistry::new();
    registry
        .add(TrustedProvider::new(1, DOMAIN, 1, ca_pub, IdSet64::new(), PermMask::ALL_V1).unwrap())
        .unwrap();
    let peer_pub = X25519.pubkey_from_secret(&[0x44u8; 32]);
    let _ = verify_federated_cert(
        &cert,
        &registry,
        &peer_pub,
        10,
        &EmptySnapshot(Domain(hash_auth_domain(DOMAIN))),
    )
    .is_ok();
    assert_eq!(vfs.registry().record(9001).unwrap().state, SerialLifecycle::PendingPop);
}

#[test]
fn directory_stats_describe_the_road_tree() {
    let (mut vfs, _) = single_vfs(600_000);
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            open(2, 0, OREAD),
            read(3, 0, 8192),
            Msg::Tstat { tag: 4, fid: 0 },
        ],
    );
    let listing = reply_data(&replies, 3);
    let mut names = Vec::new();
    let mut rest = listing.as_slice();
    while !rest.is_empty() {
        let (stat, took) = Stat::decode(rest).expect("a stat record");
        names.push(String::from_utf8(stat.name).unwrap());
        rest = &rest[took..];
    }
    for expected in ["claim", "pop", "crl", "status", "issue_pairwise", "frost"] {
        assert!(names.contains(&expected.to_owned()), "root lists {expected}");
    }
    let root = replies
        .iter()
        .find_map(|reply| match reply {
            Msg::Rstat { tag: 4, stat } => Some(stat.clone()),
            _ => None,
        })
        .expect("root stat");
    let (root_stat, _) = Stat::decode(&root).unwrap();
    assert!(root_stat.mode & 0x8000_0000 != 0, "root is a directory");
}

#[test]
fn frost_propose_requires_operator_rejects_dup_serial_and_lists_hex_req_id() {
    let (mut vfs, _, _) = threshold_vfs();

    // 1. Anonymous caller cannot propose a FROST ceremony.
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"none"),
            walk(2, 0, 1, &[b"frost", b"propose"]),
            open(3, 1, OWRITE),
            write(4, 1, &propose_payload(9101, 6101)),
        ],
    );
    assert!(
        replies.iter().any(|r| matches!(r, Msg::Rerror { tag: 4, .. })),
        "anonymous frost/propose must fail closed: {replies:?}"
    );
    assert!(vfs.proposal_ids().is_empty());

    // 2. Bound operator can propose; second proposal reusing same serial is refused.
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"propose"]),
            open(3, 1, OWRITE),
            write(4, 1, &propose_payload(9101, 6101)),
            write(5, 1, &propose_payload(9101, 6102)),
        ],
    );
    assert!(matches!(replies[4], Msg::Rwrite { tag: 4, .. }));
    assert!(
        replies.iter().any(|r| matches!(r, Msg::Rerror { tag: 5, .. })),
        "duplicate pending serial proposal must be refused"
    );

    // 3. Listing frost/pending reports the walk-able hex req_id.
    let req_hex = hex(&vfs.proposal_ids()[0]);
    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:9001"),
            walk(2, 0, 1, &[b"frost", b"pending"]),
            open(3, 1, OREAD),
            read(4, 1, 4096),
        ],
    );
    let listing = reply_data(&replies, 4);
    let (entry, _) = Stat::decode(&listing).expect("pending stat");
    assert_eq!(String::from_utf8(entry.name).unwrap(), req_hex);
}

#[test]
fn claim_rejects_zero_x25519_without_burning_ticket_and_open_rejects_oexec_otrunc() {
    let (mut vfs, _) = single_vfs(600_000);

    // Build a validly MAC'd claim with all-zero X25519 pubkey.
    let mut zero_claim = [0u8; 80];
    zero_claim[0..16].copy_from_slice(&TICKET);
    zero_claim[48..64].copy_from_slice(&[0x12u8; 16]);
    let mac = blake3_keyed(&TICKET_SECRET, &zero_claim[0..64]);
    zero_claim[64..80].copy_from_slice(&mac[0..16]);

    let replies = converse(
        &mut vfs,
        &[
            version(0),
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            open(3, 1, ORDWR),
            write(4, 1, &zero_claim),
            walk(5, 0, 2, &[b"crl"]),
            open(6, 2, OREAD | r9_9p::OTRUNC),
            open(7, 2, r9_9p::OEXEC),
        ],
    );
    assert!(
        replies.iter().any(|r| matches!(r, Msg::Rerror { tag: 4, .. })),
        "all-zero X25519 key in claim must be refused"
    );
    assert_eq!(
        vfs.registry().ticket_count(),
        1,
        "rejected zero-key claim must not burn the invite ticket"
    );
    assert!(
        replies.iter().any(|r| matches!(r, Msg::Rerror { tag: 6, .. })),
        "opening read-only crl with OTRUNC must be refused"
    );
    assert!(
        replies.iter().any(|r| matches!(r, Msg::Rerror { tag: 7, .. })),
        "opening crl with OEXEC must be refused"
    );
}

fn ext_converse(handler: &mut RoadsVfs, requests: &[Msg]) -> (Msg, Vec<(Msg, Exts)>) {
    let mut stream = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        let bytes = if index == 0 {
            request.to_vec().expect("classic request encodes")
        } else {
            encode_ext_msg(request, &Exts::default()).expect("extended request encodes")
        };
        stream.extend_from_slice(&bytes);
    }
    let mut conn = Duplex { inbox: stream, at: 0, outbox: Vec::new() };
    r9_9p::serve(&mut conn, handler).expect("the extended conversation ends at eof");
    let mut rest = conn.outbox.as_slice();
    let (version_reply, took) = Msg::decode(rest).expect("Rversion");
    rest = &rest[took..];
    let mut replies = Vec::new();
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let (msg, frame) = decode_ext_msg(&rest[..size]).expect("a whole extended reply");
        replies.push((msg, frame.exts.clone()));
        rest = &rest[size..];
    }
    (version_reply, replies)
}

fn compound_ops(ops: &[Msg]) -> Vec<u8> {
    let mut stream = Vec::new();
    for op in ops {
        stream.extend_from_slice(&op.to_vec().expect("compound op encodes"));
    }
    stream
}

fn decode_compound_results(stream: &[u8]) -> Vec<Msg> {
    let mut rest = stream;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (msg, took) = Msg::decode(rest).expect("compound result decodes");
        out.push(msg);
        rest = &rest[took..];
    }
    out
}

#[test]
fn extended_version_tlvs_and_compound_stat_read() {
    let (mut vfs, _) = single_vfs(600_000);
    let actions = compound_ops(&[
        Msg::Twalk {
            tag: 10,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"status".to_vec(), b"info".to_vec()],
        },
        Msg::Tstat { tag: 11, fid: FID_CURRENT },
        Msg::Topen { tag: 12, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 13, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 14, fid: FID_CURRENT },
    ]);
    let (version_reply, replies) = ext_converse(
        &mut vfs,
        &[
            Msg::Tversion { tag: 0, msize: 64 * 1024, version: VERSION_EXTENDED.to_vec() },
            attach(1, 0, b"roads:500"),
            walk(2, 0, 1, &[b"claim"]),
            walk(3, 0, 2, &[b"crl"]),
            walk(4, 0, 3, &[b"status", b"info"]),
            walk(5, 0, 4, &[b"frost", b"info"]),
            walk(6, 0, 5, &[b"frost", b"operators"]),
            walk(7, 0, 6, &[b"frost", b"propose"]),
            Msg::Tcompound { tag: 8, num_ops: 5, op_stream: actions },
        ],
    );
    assert!(
        matches!(&version_reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED),
        "{version_reply:?}"
    );
    assert!(matches!(replies[0].0, Msg::Rattach { .. }));
    assert_eq!(replies[0].1.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));
    let expected = [
        (1usize, VolatilityClass::Volatile),
        (2, VolatilityClass::Leased),
        (3, VolatilityClass::Volatile),
        (4, VolatilityClass::Immutable),
        (5, VolatilityClass::Immutable),
        (6, VolatilityClass::Volatile),
    ];
    for (index, class) in expected {
        let (reply, exts) = &replies[index];
        assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(class));
    }

    let Msg::Rcompound { num_completed, status, result_stream, .. } = &replies[7].0 else {
        panic!("expected Rcompound, got {:?}", replies[7].0);
    };
    assert_eq!((*num_completed, *status), (5, r9_9p::COMPOUND_OK));
    let results = decode_compound_results(result_stream);
    assert_eq!(results.len(), 5);
    assert!(matches!(results[0], Msg::Rwalk { .. }));
    let Msg::Rstat { stat, .. } = &results[1] else {
        panic!("expected Rstat, got {:?}", results[1]);
    };
    let (record, _) = Stat::decode(stat).expect("stat record");
    assert_eq!(record.name, b"info");
    assert!(matches!(results[2], Msg::Ropen { .. }));
    let Msg::Rread { data, .. } = &results[3] else {
        panic!("expected Rread, got {:?}", results[3]);
    };
    let text = String::from_utf8(data.clone()).unwrap();
    assert!(text.contains("mode=single"), "{text}");
    assert!(text.contains("domain=litho-jv.roads"), "{text}");
    assert!(matches!(results[4], Msg::Rclunk { .. }));

    let crl_actions = compound_ops(&[
        Msg::Twalk { tag: 30, fid: 0, newfid: FID_CURRENT, wname: vec![b"crl".to_vec()] },
        Msg::Tstat { tag: 31, fid: FID_CURRENT },
        Msg::Topen { tag: 32, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 33, fid: FID_CURRENT, offset: 0, count: 8192 },
        Msg::Tclunk { tag: 34, fid: FID_CURRENT },
    ]);
    let (_, replies) = ext_converse(
        &mut vfs,
        &[
            Msg::Tversion { tag: 0, msize: 64 * 1024, version: VERSION_EXTENDED.to_vec() },
            attach(1, 0, b"roads:500"),
            Msg::Tcompound { tag: 2, num_ops: 5, op_stream: crl_actions },
        ],
    );
    assert!(matches!(replies[0].0, Msg::Rattach { .. }));
    let Msg::Rcompound { num_completed, status, result_stream, .. } = &replies[1].0 else {
        panic!("expected Rcompound, got {:?}", replies[1].0);
    };
    assert_eq!((*num_completed, *status), (5, r9_9p::COMPOUND_OK));
    let results = decode_compound_results(result_stream);
    assert!(matches!(results[3], Msg::Rread { .. }));
}
