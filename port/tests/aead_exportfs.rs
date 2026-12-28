//! The `exportfs` pins: the `9P2000.aead` bootstrap with `Rversion`'s
//! `epoch[2]`, the sealed base 9P dispatch, and the O(1) CRL check
//! (DIST-15 Part A).

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CredentialError, CrlFields,
    CrlState, Domain, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use ds::idset64::IdSet64;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Handshake, Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SimpleVfs,
    verify_active_cap_entry,
};
use port::features::{
    ServerFeaturePolicy, FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_RAS_CALLBACKS,
};

const SECRET: [u8; 32] = [0x55; 32];

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn rversion_frame(msize: u32, epoch: Option<u16>) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&msize.to_le_bytes());
    b.extend_from_slice(&(port::chan::VERSION_AEAD.len() as u16).to_le_bytes());
    b.extend_from_slice(port::chan::VERSION_AEAD);
    if let Some(epoch) = epoch {
        b.extend_from_slice(&epoch.to_le_bytes());
    }
    frame(wire::RVERSION, NOTAG, &b)
}

fn plain_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut MockFactotum,
    mut client: ClientBootstrapDriver,
) -> (ExportSession, Session) {
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, factotum)
        .expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => assert_eq!(negotiated_msize, 8192),
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);

    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, factotum).expect("Rauth");
    client.absorb(&rauth);

    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, factotum).expect("Rwrite");
    client.absorb(&rwrite);

    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("the final Tread finishes the session");
    let secret = factotum.session_secret().expect("the factotum secret");
    let client_session = client.finish(secret);
    (session, client_session)
}

fn one_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    typ: u8,
    tag: u16,
    message: &Msg,
) -> Msg {
    let mut packet = client
        .seal(typ, tag, [0u8; 8], &Exts::default(), &body(message), 0)
        .expect("the client seals");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("the server handles");
    let mut reply = replies.into_iter().next().expect("the server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("the reply frames"), 0)
        .expect("the client opens the reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("the reply decodes")
}

#[test]
fn exportfs_rversion_epoch_is_absorbed_and_legacy_defaults_to_zero() {
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    client.absorb(&rversion_frame(8192, Some(7)));
    assert_eq!(client.epoch(), 7, "the trailing epoch[2] is read");

    let mut legacy = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    legacy.absorb(&rversion_frame(4096, None));
    assert_eq!(legacy.epoch(), 0, "an Rversion without epoch[2] is epoch 0");
    assert_eq!(legacy.msize(), 4096);
}

#[test]
fn exportfs_feature_policy_negotiates_tails_and_legacy_tail() {
    let config = TransportConfig::default();
    let policy = ServerFeaturePolicy {
        supported: FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS,
    };
    let expected = FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS;
    let mut server = ServerBootstrapDriver::with_feature_policy(7, config, policy);
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);

    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize: 8192,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: Some(
                FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS | FEAT_MULTIPATH | (1 << 31),
            ),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .expect("a feature-aware Tversion gets a feature-aware Rversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => assert_eq!(negotiated_msize, 8192),
        other => panic!("expected NativeAead, got {other:?}"),
    }
    let Msg::Rversion { msize, version, epoch, feature_mask } =
        msg::decode_body(wire::RVERSION, &rversion[7..]).expect("Rversion decodes")
    else {
        panic!("expected Rversion");
    };
    assert_eq!(msize, 8192);
    assert_eq!(version, port::chan::VERSION_AEAD);
    assert_eq!(epoch, Some(7), "epoch[2] tail is preserved");
    assert_eq!(
        feature_mask,
        Some(expected),
        "the server intersects and closes the client offer"
    );
    assert_eq!(server.negotiated_features(), expected);
    client.absorb(&rversion);
    assert_eq!(client.epoch(), 7);
    assert_eq!(client.negotiated_features(), expected);

    // Finish the handshake so the ExportSession stores the mask too.
    for frame in [
        frame(
            wire::TAUTH,
            1,
            &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
        ),
        frame(
            wire::TWRITE,
            2,
            &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
        ),
        frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 })),
    ] {
        client.absorb(&frame);
        let (reply, session, _) = server.on_plain_frame(&frame, &mut factotum).expect("plain step");
        client.absorb(&reply);
        if let Some(session) = session {
            assert_eq!(session.feature_mask(), expected);
            assert_eq!(session.negotiated_features(), expected);
        }
    }

    // A legacy Tversion (no tail) gets the epoch-only reply and zero features.
    let mut legacy = ServerBootstrapDriver::with_feature_policy(9, config, policy);
    let legacy_tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize: 8192,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: None,
        }),
    );
    let (reply, _, _) = legacy
        .on_plain_frame(&legacy_tversion, &mut factotum)
        .expect("legacy Tversion answered");
    let Msg::Rversion { epoch, feature_mask, .. } =
        msg::decode_body(wire::RVERSION, &reply[7..]).expect("legacy Rversion decodes")
    else {
        panic!("expected Rversion");
    };
    assert_eq!(epoch, Some(9));
    assert_eq!(feature_mask, None, "legacy reply carries no mask tail");
    assert_eq!(legacy.negotiated_features(), 0);

    // The default P0 server policy advertises zero even to a feature offer.
    let mut p0 = ServerBootstrapDriver::new(1, config);
    let (reply, _, _) = p0
        .on_plain_frame(&tversion, &mut factotum)
        .expect("default policy answers");
    let Msg::Rversion { epoch, feature_mask, .. } =
        msg::decode_body(wire::RVERSION, &reply[7..]).expect("P0 Rversion decodes")
    else {
        panic!("expected Rversion");
    };
    assert_eq!(epoch, Some(1));
    assert_eq!(feature_mask, Some(0), "feature-aware offer still gets a 6-byte tail");
    assert_eq!(p0.negotiated_features(), 0);
}

#[test]
fn exportfs_client_driver_requires_exact_rversion_tail_lengths() {
    let config = TransportConfig { msize: 4096, datagram_mesh: false, ..TransportConfig::default() };
    let mut driver = ClientBootstrapDriver::new(Role::Client, config);
    let mut body = Vec::new();
    body.extend_from_slice(&1024u32.to_le_bytes());
    body.extend_from_slice(&(port::chan::VERSION_AEAD.len() as u16).to_le_bytes());
    body.extend_from_slice(port::chan::VERSION_AEAD);
    body.extend_from_slice(&[0u8; 4]);
    driver.absorb(&frame(wire::RVERSION, NOTAG, &body));
    assert_eq!(driver.msize(), 4096, "an invalid 4-byte tail is not accepted");
    assert_eq!(driver.epoch(), 0);
    assert_eq!(driver.negotiated_features(), 0);

    driver.absorb(&rversion_frame(2048, Some(5)));
    assert_eq!(driver.msize(), 2048);
    assert_eq!(driver.epoch(), 5);
    assert_eq!(driver.negotiated_features(), 0, "epoch-only tail means zero mask");

    let mut body = Vec::new();
    body.extend_from_slice(&2048u32.to_le_bytes());
    body.extend_from_slice(&(port::chan::VERSION_AEAD.len() as u16).to_le_bytes());
    body.extend_from_slice(port::chan::VERSION_AEAD);
    body.extend_from_slice(&5u16.to_le_bytes());
    body.extend_from_slice(&(FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS).to_le_bytes());
    driver.absorb(&frame(wire::RVERSION, NOTAG, &body));
    assert_eq!(driver.msize(), 2048);
    assert_eq!(driver.epoch(), 5);
    assert_eq!(
        driver.negotiated_features(),
        FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS,
        "the exact 6-byte tail exposes the server mask"
    );
}

#[test]
fn exportfs_bootstrap_and_sealed_attach_walk_read() {
    let mut server = ServerBootstrapDriver::new(7, TransportConfig::default());
    let mut factotum = MockFactotum;
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let (mut server_session, mut client_session) =
        plain_exchange(&mut server, &mut factotum, client);

    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"hello", b"hello from exportfs");
    let root = vfs.root_qid();
    assert_ne!(file.path, root.path);

    let attach = one_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        wire::TATTACH,
        1,
        &Msg::Tattach {
            fid: 1,
            afid: 0,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        },
    );
    assert_eq!(attach, Msg::Rattach { qid: root });

    let walk = one_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        wire::TWALK,
        2,
        &Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"hello".to_vec()] },
    );
    assert_eq!(walk, Msg::Rwalk { wqid: vec![file] });

    let read = one_rpc(
        &mut client_session,
        &mut server_session,
        &mut vfs,
        wire::TREAD,
        3,
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
    );
    match read {
        Msg::Rread { data } => assert_eq!(data, b"hello from exportfs"),
        other => panic!("expected Rread, got {other:?}"),
    }
}

#[test]
fn exportfs_verify_active_cap_entry_is_o1() {
    let seed = [3u8; 32];
    let pin = RootPin {
        domain: Domain::from_name("test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(5).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
        },
    };
    let uid = Uid::new(1001).unwrap();
    let reference = CertificateRef {
        domain: pin.domain,
        issuer_id: pin.key.issuer_id,
        serial: Serial::new(9).unwrap(),
    };
    let fields = CertificateFields {
        reference,
        issuer_kid: pin.key.kid,
        subject: Subject::User(uid),
        static_x25519_pub: [15; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[9; 32]),
        valid_from: 1,
        expires: 9,
    };
    let groups = IdSet64::new();
    let leaf = BundledCertificate::sign(fields, &groups, &seed).unwrap();
    let parsed = ParsedCredential::new(leaf, None).unwrap();
    let cert = parsed.leaf();
    let make_state = |serials: &[u64], uids: &[u64]| {
        let ss = IdSet64::from_sorted_unique(serials).unwrap();
        let us = IdSet64::from_sorted_unique(uids).unwrap();
        let issuers = if ss.is_empty() {
            Vec::new()
        } else {
            vec![(pin.key.issuer_id, &ss)]
        };
        let bytes = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: 9 }
            .sign(&pin, &us, &issuers, &seed)
            .unwrap();
        let state = CrlState::restore(VerifiedCrl::verify(&bytes, &pin, 100).unwrap());
        (state, bytes)
    };
    let (revoked_state, _) = make_state(&[9], &[1001]);
    let revoked = revoked_state.fresh(100).unwrap();
    assert_eq!(
        verify_active_cap_entry(&revoked, cert, None),
        Err(CredentialError::RevokedCertificate(reference))
    );
    let (uid_state, _) = make_state(&[], &[1001]);
    let uid_fresh = uid_state.fresh(100).unwrap();
    assert_eq!(
        verify_active_cap_entry(&uid_fresh, cert, None),
        Err(CredentialError::RevokedUser(pin.domain, uid))
    );
    let (ok_state, ok_bytes) = make_state(&[], &[]);
    let ok = ok_state.fresh(100).unwrap();
    assert_eq!(verify_active_cap_entry(&ok, cert, None), Ok(()));

    let mut old_magic = ok_bytes.clone();
    old_magic[..8].copy_from_slice(b"R9CRL002");
    assert!(VerifiedCrl::verify(&old_magic, &pin, 100).is_err());
}
/// A Noise-shaped mock: Msg1 leaves the client, Msg2 answers from the
/// server, and both ends finish on the same generated session secret —
/// distinct from the fixed seam's `SECRET`.
struct NoiseFactotum {
    role: Role,
    secret: Key,
    saw_msg1: bool,
}

impl FactotumRpcChan for NoiseFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }
    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.role = role;
        Ok(if role == Role::Client { b"noise msg1".to_vec() } else { Vec::new() })
    }
    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        if self.role == Role::Server {
            assert_eq!(inbound, b"noise msg1");
            self.saw_msg1 = true;
            Ok(b"noise msg2".to_vec())
        } else {
            assert_eq!(inbound, b"noise msg2");
            Ok(Vec::new())
        }
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(self.secret.clone())
    }
}

#[test]
fn exportfs_noise_exchange_generates_the_session_secret() {
    const NOISE_SECRET: [u8; 32] = [0x77; 32];
    let config = TransportConfig::default();
    let mut server_f = NoiseFactotum {
        role: Role::Server,
        secret: Key::from_bytes(NOISE_SECRET),
        saw_msg1: false,
    };
    server_f.begin(Role::Server).expect("server begin");
    let mut client_f = NoiseFactotum {
        role: Role::Client,
        secret: Key::from_bytes(NOISE_SECRET),
        saw_msg1: false,
    };
    let msg1 = client_f.begin(Role::Client).expect("client begin");

    let mut server = ServerBootstrapDriver::new(0, config);
    let mut client_hs = Handshake::new(Role::Client, config);
    let feed = |server: &mut ServerBootstrapDriver,
                client_hs: &mut Handshake,
                server_f: &mut NoiseFactotum,
                frame: Vec<u8>|
     -> Vec<u8> {
        client_hs.absorb_plain(&frame);
        let (reply, _, _) = server.on_plain_frame(&frame, server_f).expect("server answers");
        client_hs.absorb_plain(&reply);
        reply
    };

    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec(), feature_mask: None }),
    );
    let _ = feed(&mut server, &mut client_hs, &mut server_f, tversion);
    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    let _ = feed(&mut server, &mut client_hs, &mut server_f, tauth);
    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: msg1 }),
    );
    let _ = feed(&mut server, &mut client_hs, &mut server_f, twrite);
    assert!(server_f.saw_msg1, "the server consumed Msg1");
    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client_hs.absorb_plain(&tread);
    let (rread, server_session, _) = server
        .on_plain_frame(&tread, &mut server_f)
        .expect("server answers the Tread");
    client_hs.absorb_plain(&rread);
    let msg2 = match msg::decode_body(wire::RREAD, &rread[7..]).expect("Rread") {
        Msg::Rread { data } => data,
        other => panic!("expected Rread, got {other:?}"),
    };
    client_f.exchange(&msg2).expect("client consumes Msg2");
    let secret = client_f.session_secret().expect("client secret");
    let server_secret = server_f.session_secret().expect("server secret");
    assert!(secret.ct_eq(&server_secret), "both ends derive the same secret");

    let mut client_session = client_hs.finish(secret);
    let mut attach = client_session
        .seal(
            wire::TATTACH,
            4,
            [0u8; 8],
            &Exts::default(),
            &body(&Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() }),
            0,
        )
        .expect("client seals");
    let mut server_session = server_session.expect("server session");
    let mut vfs = SimpleVfs::new();
    let mut factotum = MockFactotum;
    let replies = server_session
        .handle_packet(&mut attach, &mut vfs, 0, &mut factotum)
        .expect("server handles");
    let mut reply = replies.into_iter().next().expect("server replies");
    let verified = client_session
        .open(Unverified::new(&mut reply, 8192).expect("reply frames"), 0)
        .expect("client opens");
    assert_eq!(verified.header().typ, wire::RATTACH);
}
