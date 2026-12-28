//! Canonical certified Noise IK, grant, tamper, bounds, and old-format rejection tests.

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CredentialError,
    CrlFields, CrlState, Domain, GROUP_LIMITS, IssuerId, KeyId, MAX_CREDENTIAL_LEN,
    ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::blake3_hash;
use crypto::noise_ik::{
    AEAD_LABEL, CLIENT_DONE_LEN, Client, Decision, Dh25519, Error, GRANT_LABEL, GRANT_MAGIC,
    GRANT_PREFIX_LEN, Grant, Local, MAX_GRANT, MAX_MSG1, MAX_MSG2, MAX_SERVER_DONE, MIN_GRANT,
    MIN_MSG1, MIN_MSG2, MIN_SERVER_DONE, NODE_ID_LABEL, NOISE_PROTOCOL_NAME, PROLOGUE, Policy,
    Request, Salt, Secret, Server, ServerOutcome, Trust, X25519, node_id_from_pubkey,
};
use ds::idset64::IdSet64;

const ROOT: [u8; 32] = [11; 32];
const SUB: [u8; 32] = [12; 32];
const CLIENT: [u8; 32] = [13; 32];
const SERVER: [u8; 32] = [14; 32];
const PSK: [u8; 32] = [15; 32];
const HOME: Domain = Domain([5; 16]);
const UID: u64 = (1 << 53) + 1;
const NOW: u64 = 1_000_000;
const GID: u64 = (1 << 32) + 1;

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn key(seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([seed[0]; 16]).unwrap(),
        kid: KeyId::new(4).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn crl(pin: &RootPin, uids: &[u64], issuer: Option<IssuerId>) -> CrlState {
    let serials = set(&[u64::MAX]);
    let entries = issuer.map(|id| (id, &serials));
    let fields = CrlFields { seq: 17, current_epoch: 6, min_valid_epoch: 2 };
    let bytes = fields.sign(pin, &set(uids), entries.as_slice(), &ROOT).unwrap();
    CrlState::restore(VerifiedCrl::verify(&bytes, pin, NOW).unwrap())
}

fn issue(
    domain: Domain,
    subject: Subject,
    secret: &[u8; 32],
    delegated: bool,
    groups: &IdSet64,
) -> Vec<u8> {
    let sign = |seed: &[u8; 32], secret: &[u8; 32], subject: Subject, serial: u64| {
        let issuer = key(seed);
        let fields = CertificateFields {
            reference: CertificateRef {
                domain,
                issuer_id: issuer.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: issuer.kid,
            valid_from: 2,
            expires: 9,
            static_x25519_pub: X25519.pubkey_from_secret(secret),
            beacon_signing_pub: match subject {
                Subject::Authority(_) => [0; 32],
                Subject::Node | Subject::User(_) => DalekEd25519.pubkey_from_seed(&[0x44; 32]),
            },
            subject,
        };
        BundledCertificate::sign(fields, groups, seed).unwrap()
    };
    let parent = delegated.then(|| sign(&ROOT, &[21; 32], Subject::Authority(key(&SUB)), u64::MAX));
    let leaf = sign(
        if delegated { &SUB } else { &ROOT },
        secret,
        subject,
        if secret == &SERVER { 2 } else { u64::MAX },
    );
    ParsedCredential::new(leaf, parent).unwrap().to_bytes().unwrap()
}

struct Fixture {
    pin: RootPin,
    state: CrlState,
    user: Vec<u8>,
    node: Vec<u8>,
}

impl Fixture {
    fn new(domain: Domain) -> Self {
        let pin = RootPin { domain, key: key(&ROOT) };
        Self {
            pin,
            state: crl(&pin, &[], None),
            user: issue(
                domain,
                Subject::User(Uid::new(UID).unwrap()),
                &CLIENT,
                true,
                &set(&[0, 63, 64, GID, u64::MAX]),
            ),
            node: issue(domain, Subject::Node, &SERVER, false, &set(&[])),
        }
    }

    fn trust(&self) -> Trust<'_> {
        Trust { pin: &self.pin, crl: &self.state, epoch_floor: 5 }
    }

    fn client(&self) -> Client<'_> {
        Client {
            local: Local {
                secret: &CLIENT,
                psk: &PSK,
                credential: &self.user,
                trust: self.trust(),
            },
            server_pin: X25519.pubkey_from_secret(&SERVER),
            policy_domain: HOME,
        }
    }

    fn server(&self) -> Server<'_> {
        Server {
            local: Local {
                secret: &SERVER,
                psk: &PSK,
                credential: &self.node,
                trust: self.trust(),
            },
            foreign: None,
            policy: Policy { domain: HOME, sequence: 123, provider_slot: 0 },
        }
    }
}

fn respond(
    server: &Server<'_>,
    msg: &[u8],
    policy: impl for<'a> FnOnce(Request<'a>) -> Result<Decision<'a>, Error>,
) -> Result<(Vec<u8>, ServerOutcome), Error> {
    server.respond(NOW, Secret::new([18; 32]), Secret::new([19; 32]), msg, policy)
}

fn approve<'a>(r: Request<'a>, effective: &IdSet64) -> Result<Decision<'a>, Error> {
    let peer = r.peer();
    let certificates = (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
    let policy = r.policy();
    r.allow(
        peer.principal(),
        certificates,
        policy.provider_slot,
        policy.sequence,
        (policy.domain, effective),
    )
}

fn max_set() -> IdSet64 {
    let mut ids = Vec::with_capacity(7 * 32768 + 4044);
    for bucket in 0u64..7 {
        for i in 0u64..32768 {
            ids.push((bucket << 16) | (i * 2));
        }
    }
    for i in 0u64..4044 {
        ids.push((7u64 << 16) | (i * 2));
    }
    let set = IdSet64::from_sorted_unique(&ids).unwrap();
    assert_eq!(set.encoded_len().unwrap(), GROUP_LIMITS.bytes);
    set
}

#[test]
fn canonical_roundtrip_emits_canonical_grant_and_vectors() {
    assert_eq!(NOISE_PROTOCOL_NAME, b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3".as_slice());
    assert_eq!(PROLOGUE, b"9P2000.aead/factotum".as_slice());
    assert_eq!(NODE_ID_LABEL, b"r9 mesh node id".as_slice());
    assert_eq!(AEAD_LABEL, b"r9 noise aead".as_slice());
    assert_eq!(GRANT_MAGIC, b"R9GRANT\0");
    assert_eq!(GRANT_LABEL, b"r9 mesh grant\0");
    assert_eq!(GRANT_PREFIX_LEN, 144);
    assert_eq!((MIN_GRANT, MAX_GRANT), (176, 65_680));
    assert_eq!((MIN_MSG1, MAX_MSG1), (448, 131_744));
    assert_eq!((MIN_MSG2, MAX_MSG2), (240, 65_744));
    assert_eq!((CLIENT_DONE_LEN, MIN_SERVER_DONE, MAX_SERVER_DONE), (80, 560, 197_360));

    let f = Fixture::new(HOME);
    let (pending, msg1) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap();
    let effective = set(&[GID, u64::MAX]);
    let (msg2, server) = respond(&f.server(), &msg1, |r| approve(r, &effective)).unwrap();
    let client = pending.finish(&f.client(), NOW, &msg2).unwrap();

    assert_eq!(client.session_secret[..], server.outcome.session_secret[..]);
    assert_eq!(server.peer_credential(), f.user);
    assert_eq!(client.grant(), server.outcome.grant());
    assert_eq!(client.peer_static_pub, X25519.pubkey_from_secret(&SERVER));
    assert_eq!(client.peer_node_id(), node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER)));
    assert_eq!(client.token(), server.outcome.token());
    assert_eq!(msg1.len(), 144 + f.user.len());
    assert_eq!(msg2.len(), 64 + client.grant().len());

    let grant = client.grant();
    assert_eq!(&grant[..8], b"R9GRANT\0");
    assert_eq!(&grant[8..12], &(grant.len() as u32).to_le_bytes());
    assert_eq!(&grant[12..16], &[3, 0, 6, 0]);
    assert_eq!(grant[16..32], HOME.0);
    assert_eq!(grant[32..48], [12; 16]);
    assert_eq!(grant[48..56], u64::MAX.to_le_bytes());
    assert_eq!(grant[56..64], UID.to_le_bytes());
    assert_eq!(grant[64..80], HOME.0);
    assert_eq!(
        grant[80..112],
        blake3_hash(&[b"r9 mesh groups\0".as_slice(), &HOME.0, &grant[144..]].concat())
    );
    assert_ne!(&grant[112..144], &[0; 32]);
    assert_eq!(&grant[144..152], b"R9IDSET\0");
    let groups = IdSet64::decode_exact(&grant[144..], GROUP_LIMITS).unwrap();
    assert_eq!(groups.iter().collect::<Vec<_>>(), vec![GID, u64::MAX]);

    let parsed = ParsedCredential::from_bytes(&f.user).unwrap();
    let fresh = f.state.fresh(NOW).unwrap();
    let epoch = crypto::crl::current_epoch(fresh.fields().current_epoch, 5);
    let peer = parsed.verify(&f.pin, &X25519.pubkey_from_secret(&CLIENT), epoch, &fresh).unwrap();
    let checked = Grant::check(grant, &peer, HOME).unwrap();
    assert_eq!(checked.server_epoch, 6);
    assert_eq!(checked.token, client.token());
    assert_eq!(checked.effective.iter().collect::<Vec<_>>(), vec![GID, u64::MAX]);

    assert_eq!(
        blake3::hash(grant).to_hex().as_str(),
        "c9b677111db92a3d12d281189ff6da1edaecb3e5c97deec931c8df7efc19da89"
    );
    assert_eq!(
        blake3::hash(&grant[80..112]).to_hex().as_str(),
        "35ba605be2bf7c65c492d48236cea452904e170ba68cba6b36854073fce06ad3"
    );
    assert_eq!(
        blake3::hash(&msg1).to_hex().as_str(),
        "97d26e007cf0179a7f2cf1da73d9b72acabe8e6e35fc0e91c373146791173ccc"
    );
    assert_eq!(
        blake3::hash(&msg2).to_hex().as_str(),
        "02bc5926ffa4b1e116ad848cec299d805dceb96ab0080814fb448e0cdf906015"
    );
    assert_eq!(
        hex(&grant[112..144]),
        "16c4504e75647828bda7b7e734ce8d28355b33def078793c2e5d07717a870e15"
    );
    let node_id = server.outcome.peer_node_id();
    let server_done = [
        &server.outcome.session_secret[..],
        server.outcome.token().as_slice(),
        &node_id[..],
        server.outcome.grant(),
        server.peer_credential(),
    ]
    .concat();
    assert_eq!(
        blake3::hash(&server_done).to_hex().as_str(),
        "56b1f6bf0c17ca51dd077fc23024710d4254b92ac12caa9db1c3f32eaec1c97c"
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn canonical_maximum_messages_fit_contract_bounds() {
    let max = max_set();
    let pin = RootPin { domain: HOME, key: key(&ROOT) };
    let f = Fixture {
        pin,
        state: crl(&pin, &[], None),
        user: issue(HOME, Subject::User(Uid::new(UID).unwrap()), &CLIENT, true, &max),
        node: issue(HOME, Subject::Node, &SERVER, false, &set(&[])),
    };
    assert_eq!(f.user.len(), MAX_CREDENTIAL_LEN);
    let (pending, msg1) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap();
    assert_eq!(msg1.len(), MAX_MSG1);
    let (msg2, server) = respond(&f.server(), &msg1, |r| approve(r, &max)).unwrap();
    assert_eq!(msg2.len(), MAX_MSG2);
    let client = pending.finish(&f.client(), NOW, &msg2).unwrap();
    assert_eq!(client.session_secret[..], server.outcome.session_secret[..]);
    assert_eq!(client.grant().len(), MAX_GRANT);
    assert_eq!(server.peer_credential().len(), MAX_CREDENTIAL_LEN);
    assert_eq!(80 + client.grant().len() + server.peer_credential().len(), MAX_SERVER_DONE);
    assert_eq!(
        IdSet64::decode_exact(&client.grant()[GRANT_PREFIX_LEN..], GROUP_LIMITS).unwrap().len(),
        max.len()
    );
}

#[test]
fn rejects_tampering_truncation_excess_and_wrong_psk() {
    let f = Fixture::new(HOME);
    let effective = set(&[GID]);
    let (_, msg1) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap();
    for i in [0, 32, 96, msg1.len() - 1] {
        let mut bad = msg1.clone();
        bad[i] ^= 1;
        assert!(respond(&f.server(), &bad, |_| panic!()).is_err());
    }
    for n in [296, MIN_MSG1 - 1, MAX_MSG1 + 1] {
        let mut bad = msg1.clone();
        bad.resize(n, 0);
        assert!(matches!(respond(&f.server(), &bad, |_| panic!()), Err(Error::Length)));
    }
    for n in [msg1.len() - 1, msg1.len() + 1] {
        let mut bad = msg1.clone();
        bad.resize(n, 0);
        assert!(respond(&f.server(), &bad, |_| panic!()).is_err());
    }
    let (reply, _) = respond(&f.server(), &msg1, |r| approve(r, &effective)).unwrap();
    for n in [112, MIN_MSG2 - 1, MAX_MSG2 + 1] {
        let mut bad = reply.clone();
        bad.resize(n, 0);
        assert!(matches!(
            f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap().0.finish(
                &f.client(),
                NOW,
                &bad
            ),
            Err(Error::Length)
        ));
    }
    for n in [reply.len() - 1, reply.len() + 1] {
        let mut bad = reply.clone();
        bad.resize(n, 0);
        assert!(
            f.client()
                .start(NOW, Secret::new([17; 32]), Salt::new([8; 8]))
                .unwrap()
                .0
                .finish(&f.client(), NOW, &bad)
                .is_err()
        );
    }
    for i in [0, 32, reply.len() - 1] {
        let mut bad = reply.clone();
        bad[i] ^= 1;
        assert!(
            f.client()
                .start(NOW, Secret::new([17; 32]), Salt::new([8; 8]))
                .unwrap()
                .0
                .finish(&f.client(), NOW, &bad)
                .is_err()
        );
    }
    let mut wrong_psk = f.client();
    wrong_psk.local.psk = &[1; 32];
    assert!(
        f.client()
            .start(NOW, Secret::new([17; 32]), Salt::new([8; 8]))
            .unwrap()
            .0
            .finish(&wrong_psk, NOW, &reply)
            .is_err()
    );
    let mut low_order = f.client();
    low_order.server_pin = [0; 32];
    assert!(matches!(
        low_order.start(NOW, Secret::new([17; 32]), Salt::new([8; 8])),
        Err(Error::Noise(_))
    ));
}

#[test]
fn grant_checks_canonical_layout_and_rejects_tampering() {
    let f = Fixture::new(HOME);
    let effective = set(&[GID]);
    let (pending, msg1) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap();
    let (msg2, server) = respond(&f.server(), &msg1, |r| approve(r, &effective)).unwrap();
    let client = pending.finish(&f.client(), NOW, &msg2).unwrap();
    let grant = client.grant();
    let parsed = ParsedCredential::from_bytes(&f.user).unwrap();
    let fresh = f.state.fresh(NOW).unwrap();
    let epoch = crypto::crl::current_epoch(fresh.fields().current_epoch, 5);
    let peer = parsed.verify(&f.pin, &X25519.pubkey_from_secret(&CLIENT), epoch, &fresh).unwrap();
    assert!(Grant::check(grant, &peer, HOME).is_ok());
    for i in [0, 8, 12, 13, 15, 16, 32, 48, 56, 64, 80, 111, 144, grant.len() - 1] {
        let mut bad = grant.to_vec();
        bad[i] ^= 1;
        assert!(Grant::check(&bad, &peer, HOME).is_err());
    }
    let mut old_magic = grant.to_vec();
    old_magic[..8].copy_from_slice(b"R9GRANT2");
    assert!(Grant::check(&old_magic, &peer, HOME).is_err());
    let mut old_set = grant.to_vec();
    old_set[144..152].copy_from_slice(b"R9IDSET1");
    assert!(Grant::check(&old_set, &peer, HOME).is_err());
    let mut zero_token = grant.to_vec();
    zero_token[112..144].fill(0);
    assert!(matches!(Grant::check(&zero_token, &peer, HOME), Err(Error::Grant)));
    let mut trailing = grant.to_vec();
    trailing.push(0);
    assert!(Grant::check(&trailing, &peer, HOME).is_err());
    assert!(matches!(Grant::check(&grant[..MIN_GRANT - 1], &peer, HOME), Err(Error::Length)));
    let mut oversized = grant.to_vec();
    oversized.resize(MAX_GRANT + 1, 0);
    assert!(matches!(Grant::check(&oversized, &peer, HOME), Err(Error::Length)));
    assert_eq!(server.outcome.grant(), grant);
}

#[test]
fn rejects_r9grant2_old_label_and_legacy_fixed_messages() {
    assert_eq!(GRANT_MAGIC, b"R9GRANT\0");
    assert_ne!(GRANT_MAGIC, b"R9GRANT2");
    assert_eq!(GRANT_LABEL, b"r9 mesh grant\0");
    assert_ne!(GRANT_LABEL, b"r9 mesh grant v2\0".as_slice());

    let f = Fixture::new(HOME);
    let (_, msg1) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap();
    for n in [296, 112, MIN_MSG1 - 1, MAX_MSG1 + 1] {
        let mut bad = msg1.clone();
        bad.resize(n, 0);
        assert!(matches!(respond(&f.server(), &bad, |_| panic!()), Err(Error::Length)));
    }
    let finish = |bad: &[u8]| {
        f.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap().0.finish(
            &f.client(),
            NOW,
            bad,
        )
    };
    for n in [112, MIN_MSG2 - 1, MAX_MSG2 + 1] {
        let bad = vec![0u8; n];
        assert!(matches!(finish(&bad), Err(Error::Length)));
    }

    let mut old_credential = f.user.clone();
    old_credential[..8].copy_from_slice(b"R9CRED02");
    let mut client = f.client();
    client.local.credential = &old_credential;
    assert!(matches!(
        client.start(NOW, Secret::new([17; 32]), Salt::new([8; 8])),
        Err(Error::Credential(CredentialError::Unsupported))
    ));

    let mut old_set = f.user.clone();
    old_set[16 + 256..16 + 256 + 8].copy_from_slice(b"R9IDSET1");
    let mut client = f.client();
    client.local.credential = &old_set;
    assert!(matches!(
        client.start(NOW, Secret::new([17; 32]), Salt::new([8; 8])),
        Err(Error::Credential(_))
    ));
}
