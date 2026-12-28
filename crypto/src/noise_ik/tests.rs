use super::*;
use crate::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CrlFields, IssuerId, KeyId, Serial,
    Subject, Uid, VerifiedCrl,
};
use crate::key::{DalekEd25519, Ed25519Signer};
use crate::mac::blake3_hash;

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
    groups: &[u64],
) -> Vec<u8> {
    let sign = |seed, secret, subject, serial| {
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
        BundledCertificate::sign(fields, &set(groups), seed).unwrap()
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
                &[0, 63, 64, GID, u64::MAX],
            ),
            node: issue(domain, Subject::Node, &SERVER, false, &[]),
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

    fn start(&self) -> (Pending, Vec<u8>) {
        self.client().start(NOW, Secret::new([17; 32]), Salt::new([8; 8])).unwrap()
    }
}

fn respond(
    server: &Server<'_>,
    msg: &[u8],
    policy: impl for<'a> FnOnce(Request<'a>) -> Result<Decision<'a>, Error>,
) -> Result<(Vec<u8>, ServerOutcome), Error> {
    server.respond(NOW, Secret::new([18; 32]), Secret::new([19; 32]), msg, policy)
}

fn approve<'a>(r: Request<'a>, ids: &[u64]) -> Result<Decision<'a>, Error> {
    let peer = r.peer();
    let certificates = (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
    let policy = r.policy();
    r.allow(
        peer.principal(),
        certificates,
        policy.provider_slot,
        policy.sequence,
        (policy.domain, &set(ids)),
    )
}

#[test]
fn direct_node_and_delegated_user_preserve_wire_identity_and_filtered_groups() {
    let mut f = Fixture::new(HOME);
    for user in [true, false] {
        if !user {
            f.user = issue(HOME, Subject::Node, &CLIENT, false, &[]);
        }
        let effective: &[u64] = if user { &[GID, u64::MAX] } else { &[] };
        let (pending, msg1) = f.start();
        let (msg2, server) = respond(&f.server(), &msg1, |r| approve(r, effective)).unwrap();
        let client = pending.finish(&f.client(), NOW, &msg2).unwrap();
        assert_eq!(client.session_secret[..], server.outcome.session_secret[..]);
        assert_eq!(server.peer_credential(), f.user);
        assert_eq!(client.grant(), server.outcome.grant());
        let grant = client.grant();
        assert_eq!(msg1.len(), 144 + f.user.len());
        assert_eq!(msg2.len(), 64 + grant.len());
        if !user {
            assert_eq!((msg1.len(), msg2.len()), (448, 240));
        }
        assert_eq!(&grant[..8], b"R9GRANT\0");
        assert_eq!(&grant[8..12], &(grant.len() as u32).to_le_bytes());
        assert_eq!(&grant[12..16], &[if user { 3 } else { 1 }, 0, 6, 0]);
        assert_eq!(grant[16..32], HOME.0);
        assert_eq!(grant[32..48], [if user { 12 } else { 11 }; 16]);
        assert_eq!(grant[48..56], u64::MAX.to_le_bytes());
        assert_eq!(grant[56..64], (if user { UID } else { 0 }).to_le_bytes());
        assert_eq!(grant[64..80], HOME.0);
        assert_eq!(
            grant[80..112],
            blake3_hash(&[b"r9 mesh groups\0".as_slice(), &HOME.0, &grant[144..]].concat())
        );
        let groups = IdSet64::decode_exact(&grant[144..], GROUP_LIMITS).unwrap();
        assert_eq!(groups.iter().collect::<Vec<_>>(), effective);
        assert_eq!(&grant[144..152], b"R9IDSET\0");
        let (expected_grant, expected_digest) = if user {
            (
                "c9b677111db92a3d12d281189ff6da1edaecb3e5c97deec931c8df7efc19da89",
                "35ba605be2bf7c65c492d48236cea452904e170ba68cba6b36854073fce06ad3",
            )
        } else {
            (
                "c929ca4c428cd3daba4ec2d2489520238bbe25739976319a2c767ecebd8d7166",
                "3aa65ca511a46ab45a852e77f89ee91595db68711bfb07f2f7a4f227b31760a6",
            )
        };
        assert_eq!(blake3::hash(grant).to_hex().as_str(), expected_grant);
        assert_eq!(blake3::hash(&grant[80..112]).to_hex().as_str(), expected_digest);
    }
}

#[test]
fn foreign_projection_uses_the_selected_origin_and_serving_commitment() {
    let origin = Fixture::new(Domain([55; 16]));
    let home = Fixture::new(HOME);
    let mut server = home.server();
    let (pending, msg1) = origin.start();
    assert!(respond(&server, &msg1, |_| panic!()).is_err());
    server.foreign = Some(origin.trust());
    server.policy.provider_slot = 513;
    let (msg2, _) = respond(&server, &msg1, |r| approve(r, &[9])).unwrap();
    let result = pending.finish(&origin.client(), NOW, &msg2).unwrap();
    let grant = result.grant();
    assert_eq!(grant[16..32], origin.pin.domain.0);
    assert_eq!(grant[64..80], HOME.0);
    assert_eq!(
        grant[80..112],
        blake3_hash(&[b"r9 mesh groups\0".as_slice(), &HOME.0, &grant[144..]].concat())
    );
}

#[test]
fn both_issuer_qualified_references_uid_and_freshness_gate_policy_and_completion() {
    let mut f = Fixture::new(HOME);
    let (pending, msg1) = f.start();
    let (msg2, _) = respond(&f.server(), &msg1, |r| approve(r, &[GID])).unwrap();
    assert!(matches!(
        f.server().respond(
            NOW + 200_000,
            Secret::new([4; 32]),
            Secret::new([5; 32]),
            &msg1,
            |_| panic!()
        ),
        Err(Error::Crl(_))
    ));
    f.state = CrlState::default();
    assert!(matches!(respond(&f.server(), &msg1, |_| panic!()), Err(Error::Crl(_))));
    for issuer in [key(&ROOT).issuer_id, key(&SUB).issuer_id] {
        f.state = crl(&f.pin, &[], Some(issuer));
        assert!(
            matches!(respond(&f.server(), &msg1, |_| panic!()), Err(Error::Credential(CredentialError::RevokedCertificate(id))) if id.issuer_id == issuer)
        );
    }
    f.state = crl(&f.pin, &[UID], None);
    assert!(matches!(
        respond(&f.server(), &msg1, |_| panic!()),
        Err(Error::Credential(CredentialError::RevokedUser(..)))
    ));
    assert!(matches!(
        pending.finish(&f.client(), NOW, &msg2),
        Err(Error::Credential(CredentialError::RevokedUser(..)))
    ));
}

#[test]
fn dial_and_serve_require_own_valid_key_bound_credential() {
    let mut f = Fixture::new(HOME);
    f.state = crl(&f.pin, &[], Some(IssuerId::new([77; 16]).unwrap()));
    let (_, msg) = f.start();
    assert!(respond(&f.server(), &msg, |r| approve(r, &[GID])).is_ok());
    let mut client = f.client();
    client.local.secret = &SERVER;
    assert!(matches!(
        client.start(NOW, Secret::new([8; 32]), Salt::new([7; 8])),
        Err(Error::Credential(CredentialError::KeyBinding))
    ));
    let mut server = f.server();
    server.local.credential = &f.user;
    assert!(matches!(
        respond(&server, &msg, |_| panic!()),
        Err(Error::Credential(CredentialError::KeyBinding))
    ));
    let mut server = f.server();
    server.local.trust.epoch_floor = 10;
    assert!(matches!(
        respond(&server, &msg, |_| panic!()),
        Err(Error::Credential(CredentialError::OutsideValidity))
    ));
    f.node = issue(HOME, Subject::User(Uid::new(11).unwrap()), &SERVER, false, &[]);
    assert!(matches!(respond(&f.server(), &msg, |_| panic!()), Err(Error::Denied)));
}

#[test]
fn token_commits_to_effective_groups_and_authenticated_exchange() {
    let f = Fixture::new(HOME);
    let (_, msg) = f.start();
    let (_, other) = f.client().start(NOW, Secret::new([17; 32]), Salt::new([9; 8])).unwrap();
    let token = |bytes: &[u8], gid| {
        let (_, result) = respond(&f.server(), bytes, |r| approve(r, &[gid])).unwrap();
        *result.outcome.token()
    };
    let original = token(&msg, GID);
    assert_ne!(original, token(&msg, 64));
    assert_ne!(original, token(&other, GID));
}

#[test]
fn denial_stale_decision_wrong_identity_route_or_local_escalation_cannot_issue() {
    let f = Fixture::new(HOME);
    let (_, msg) = f.start();
    for case in 0..8 {
        let result = respond(&f.server(), &msg, |r| {
            let peer = r.peer();
            let mut origin = peer.principal();
            let mut refs =
                (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
            let mut p = r.policy();
            match case {
                0 => return Err(Error::Denied),
                1 => origin = Principal::Anonymous,
                2 => refs.0.serial = Serial::new(1).unwrap(),
                3 => refs.1 = None,
                4 => p.sequence -= 1,
                5 => p.provider_slot += 1,
                6 => p.domain = Domain([0; 16]),
                _ => return approve(r, &[GID, 42 + GID]),
            }
            r.allow(origin, refs, p.provider_slot, p.sequence, (p.domain, &set(&[GID])))
        });
        assert!(matches!(result, Err(Error::Denied)));
    }
    let oversized = (0..8 * 65536).step_by(2).collect::<Vec<_>>();
    assert!(matches!(respond(&f.server(), &msg, |r| approve(r, &oversized)), Err(Error::Length)));
}

#[test]
fn tamper_wrong_psk_truncation_excess_and_legacy_refused() {
    let f = Fixture::new(HOME);
    let (_, msg) = f.start();
    for i in [0, 32, 96, msg.len() - 1] {
        let mut bad = msg.clone();
        bad[i] ^= 1;
        assert!(respond(&f.server(), &bad, |_| panic!()).is_err());
    }
    for n in [296, msg.len() - 1, msg.len() + 1, MAX_MSG1 + 1] {
        let mut bad = msg.clone();
        bad.resize(n, 0);
        assert!(respond(&f.server(), &bad, |_| panic!()).is_err());
    }
    let (reply, _) = respond(&f.server(), &msg, |r| approve(r, &[GID])).unwrap();
    for n in [112, reply.len() - 1, reply.len() + 1, MAX_MSG2 + 1] {
        let mut bad = reply.clone();
        bad.resize(n, 0);
        assert!(f.start().0.finish(&f.client(), NOW, &bad).is_err());
    }
    for i in [0, 32, reply.len() - 1] {
        let mut bad = reply.clone();
        bad[i] ^= 1;
        assert!(f.start().0.finish(&f.client(), NOW, &bad).is_err());
    }
    let mut client = f.client();
    client.local.psk = &[1; 32];
    assert!(f.start().0.finish(&client, NOW, &reply).is_err());
}

#[test]
fn authenticated_but_malformed_metadata_or_credential_never_reaches_policy() {
    let f = Fixture::new(HOME);
    for i in [0, 1, 5, 6, 16, 24, 28, 16 + 16 + 192, 16 + 16 + 256] {
        let mut sym = SymmetricState::initialize(PROLOGUE);
        let pin = f.client().server_pin;
        sym.mix_hash(&pin);
        let mut msg = vec![0; 144 + f.user.len()];
        sym.send_first(
            &X25519,
            &[17; 32],
            &CLIENT,
            &X25519.pubkey_from_secret(&CLIENT),
            &pin,
            &mut msg,
        )
        .unwrap();
        let mut auth = vec![0; 16];
        auth[0] = 3;
        auth[4] = 6;
        auth.extend_from_slice(&f.user);
        auth[i] ^= 2;
        sym.encrypt_and_hash(&auth, &mut msg[96..]).unwrap();
        assert!(respond(&f.server(), &msg, |_| panic!()).is_err());
    }
}

#[test]
fn authenticated_grant_must_match_canonical_frame_principal_and_policy() {
    let f = Fixture::new(HOME);
    let (_, msg) = f.start();
    let (_, result) = respond(&f.server(), &msg, |r| approve(r, &[GID])).unwrap();
    let grant = result.outcome.grant();
    let credential = ParsedCredential::from_bytes(&f.user).unwrap();
    let (peer, _) =
        f.trust().verify(&credential, &X25519.pubkey_from_secret(&CLIENT), NOW).unwrap();
    for i in [0, 8, 12, 13, 15, 16, 32, 48, 56, 64, 80, 144, grant.len() - 1] {
        let mut bad = grant.to_vec();
        bad[i] ^= 1;
        assert!(Grant::check(&bad, &peer, HOME).is_err());
    }
    let mut old_magic = grant.to_vec();
    old_magic[..8].copy_from_slice(b"R9GRANT2");
    assert!(Grant::check(&old_magic, &peer, HOME).is_err());
    let mut bad = grant.to_vec();
    bad.push(0);
    let h = header(&peer, HOME, 6, &bad[144..]).unwrap();
    bad[..112].copy_from_slice(&h);
    assert!(matches!(Grant::check(&bad, &peer, HOME), Err(Error::Set(_))));
}

#[test]
fn canonical_wire_constants_and_grant_token_label_are_bound() {
    assert_eq!(NOISE_PROTOCOL_NAME, b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3".as_slice());
    assert_eq!(PROLOGUE, b"9P2000.aead/factotum".as_slice());
    assert_eq!(NODE_ID_LABEL, b"r9 mesh node id".as_slice());
    assert_eq!(AEAD_LABEL, b"r9 noise aead".as_slice());
    assert_eq!(GRANT_MAGIC, b"R9GRANT\0");
    assert_eq!(GRANT_LABEL, b"r9 mesh grant\0");
    assert_ne!(GRANT_LABEL, b"r9 mesh grant v2\0".as_slice());
    assert_eq!(GRANT_PREFIX_LEN, 144);
    assert_eq!(MIN_GRANT, 176);
    assert_eq!(MAX_GRANT, 65_680);
    assert_eq!(MIN_MSG1, 448);
    assert_eq!(MAX_MSG1, 131_744);
    assert_eq!(MIN_MSG2, 240);
    assert_eq!(MAX_MSG2, 65_744);
    assert_eq!(CLIENT_DONE_LEN, 80);
    assert_eq!(MIN_SERVER_DONE, 560);
    assert_eq!(MAX_SERVER_DONE, 197_360);

    let f = Fixture::new(HOME);
    let (_, msg1) = f.start();
    let token_key = [19u8; 32];
    let (_, result) = f
        .server()
        .respond(NOW, Secret::new([18; 32]), Secret::new(token_key), &msg1, |r| approve(r, &[GID]))
        .unwrap();
    let server_public = X25519.pubkey_from_secret(&SERVER);
    let mut sym = SymmetricState::initialize(PROLOGUE);
    sym.mix_hash(&server_public);
    sym.receive_first(&X25519, &SERVER, &msg1).unwrap();
    let mut auth = Plain(buffer(msg1.len() - 128).unwrap());
    sym.decrypt_and_hash(&msg1[96..], &mut auth.0).unwrap();
    let grant = result.outcome.grant();
    let mut context = [0u8; 176];
    context[..112].copy_from_slice(&grant[..112]);
    context[112..144].copy_from_slice(&blake3_hash(result.peer_credential()));
    context[144..].copy_from_slice(&sym.h);
    let expected = keyed_tag(&token_key, GRANT_LABEL, &context);
    let old = keyed_tag(&token_key, b"r9 mesh grant v2\0", &context);
    assert_eq!(result.outcome.token(), &expected);
    assert_ne!(result.outcome.token(), &old);
}
