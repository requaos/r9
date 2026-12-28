//! Canonical meshsession tests: full verified client identity, raw/segmented
//! framing, full-width groups and the sealed byte stream.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::thread;

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Principal, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::Blake3;
use crypto::key::Dh25519;
use crypto::noise_ik::X25519;
use ds::idset64::IdSet64;
use r9_identity_transport::{Body, Kind};

use super::*;

pub(crate) const DOM: &str = "example.dom";
pub(crate) const AUTHORITY_SEED: [u8; 32] = [0x11; 32];
const CLIENT_SEED: [u8; 32] = [0x31; 32];

pub(crate) fn authority_key() -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([0x11; 16]).unwrap(),
        kid: KeyId::new(1).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&AUTHORITY_SEED),
    }
}

pub(crate) fn pin() -> crypto::identity::RootPin {
    crypto::identity::RootPin { domain: Domain::from_name(DOM), key: authority_key() }
}

pub(crate) fn groups(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

pub(crate) fn frame(ids: &[u64]) -> Vec<u8> {
    let set = groups(ids);
    let mut out = vec![0; set.encoded_len().unwrap()];
    set.encode_into(&mut out).unwrap();
    out
}

fn leaf_cert(uid: u64, _seed: &[u8; 32], public: [u8; 32], serial: u64) -> BundledCertificate {
    let issuer = authority_key();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin().domain,
            issuer_id: issuer.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: issuer.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x55; 32]),
        subject: Subject::User(Uid::new(uid).unwrap()),
    };
    BundledCertificate::sign(fields, &groups(&[0, 1, 63, u64::MAX]), &AUTHORITY_SEED).unwrap()
}

fn user_credential(uid: u64, public: [u8; 32]) -> ParsedCredential {
    ParsedCredential::new(leaf_cert(uid, &AUTHORITY_SEED, public, 9), None).unwrap()
}

fn node_credential(public: [u8; 32]) -> ParsedCredential {
    let issuer = authority_key();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin().domain,
            issuer_id: issuer.issuer_id,
            serial: Serial::new(7).unwrap(),
        },
        issuer_kid: issuer.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x66; 32]),
        subject: Subject::Node,
    };
    let leaf = BundledCertificate::sign(fields, &groups(&[0, 1]), &AUTHORITY_SEED).unwrap();
    ParsedCredential::new(leaf, None).unwrap()
}

pub(crate) fn server_done_for(
    credential: &ParsedCredential,
    effective: &[u64],
    token: [u8; 32],
    secret: [u8; 32],
    epoch: u16,
) -> Body {
    let wire = credential.to_bytes().unwrap();
    let leaf = credential.leaf().fields;
    let (flags, uid) = match leaf.subject {
        Subject::Node => (1u8, [0u8; 8]),
        Subject::User(uid) => (3u8, uid.get().to_le_bytes()),
        Subject::Authority(_) => panic!("authority is not a client"),
    };
    let frame = frame(effective);
    let serving = Domain::from_name(DOM);
    let mut grant = vec![0u8; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&((144 + frame.len()) as u32).to_le_bytes());
    grant[12] = flags;
    grant[14..16].copy_from_slice(&epoch.to_le_bytes());
    grant[16..32].copy_from_slice(&leaf.reference.domain.0);
    grant[32..48].copy_from_slice(leaf.reference.issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&leaf.reference.serial.get().to_le_bytes());
    grant[56..64].copy_from_slice(&uid);
    grant[64..80].copy_from_slice(&serving.0);
    let mut hash = Blake3::new();
    hash.update(b"r9 mesh groups\0");
    hash.update(&serving.0);
    hash.update(&frame);
    grant[80..112].copy_from_slice(&hash.finalize());
    grant[112..144].copy_from_slice(&token);
    grant.extend_from_slice(&frame);
    let mut done = Vec::new();
    done.extend_from_slice(&secret);
    done.extend_from_slice(&token);
    done.extend_from_slice(&leaf.node_id().0);
    done.extend_from_slice(&grant);
    done.extend_from_slice(&wire);
    Body::new(Kind::ServerDone, done).unwrap()
}

fn client_cred_seed() -> ([u8; 32], [u8; 32]) {
    let public = X25519.pubkey_from_secret(&CLIENT_SEED);
    (CLIENT_SEED, public)
}

pub(crate) fn good_server_done() -> (Body, ParsedCredential) {
    let (_, public) = client_cred_seed();
    let credential = user_credential(1001, public);
    let body = server_done_for(
        &credential,
        &[0, 1, 63, u64::MAX],
        [0x44; 32],
        [0x33; 32],
        7,
    );
    (body, credential)
}

#[test]
fn full_verified_client_identity_is_extracted_from_server_done() {
    let (done, credential) = good_server_done();
    let result = segmented::user_result(&done).expect("user result");
    let id = &result.identity;
    assert_eq!(id.domain, pin().domain);
    assert_eq!(id.issuer_id, authority_key().issuer_id);
    assert_eq!(id.issuer_kid, authority_key().kid);
    assert_eq!(id.serial.get(), 9);
    assert_eq!(id.leaf_serial, 9);
    assert_eq!(id.uid, Some(Uid::new(1001).unwrap()));
    assert_eq!(id.principal_uid, 1001);
    assert_eq!(id.principal, Principal::User(pin().domain, Uid::new(1001).unwrap()));
    assert_eq!(id.node_id, credential.leaf().fields.node_id());
    assert_eq!(id.peer_node_id.0, credential.leaf().fields.node_id().0);
    assert_eq!(id.serving_domain, Domain::from_name(DOM));
    assert_eq!(id.server_epoch, 7);
    assert_eq!(id.cert_flags, 3);
    assert_eq!(id.parent, None);
    assert_eq!(id.effective_frame, frame(&[0, 1, 63, u64::MAX]));
    assert!(id.effective.contains(0) && id.effective.contains(u64::MAX));
    assert_eq!(id.credential, credential.to_bytes().unwrap());
    assert_eq!(id.cap_token, [0x44; 32]);
    assert_eq!(result.cap_token, &[0x44; 32]);
    assert_eq!(result.session_secret, &[0x33; 32]);
    assert_eq!(result.epoch, 7);
    assert_eq!(result.serving, Domain::from_name(DOM));
    assert_eq!(result.credential.leaf().fields.reference.issuer_id, id.issuer_id);
}

#[test]
fn delegated_identity_exposes_issuer_kid_and_parent_reference() {
    let domain = pin().domain;
    let sub_issuer = IssuerId::new([0x22; 16]).unwrap();
    let sub_seed = [0x23; 32];
    let sub_key = AuthorityKey {
        issuer_id: sub_issuer,
        kid: KeyId::new(2).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&sub_seed),
    };
    let parent_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: authority_key().issuer_id,
            serial: Serial::new(501).unwrap(),
        },
        issuer_kid: authority_key().kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&[0x24; 32]),
        beacon_signing_pub: [0; 32],
        subject: Subject::Authority(sub_key),
    };
    let parent =
        BundledCertificate::sign(parent_fields, &groups(&[0, 1]), &AUTHORITY_SEED).unwrap();
    let parent_ref = parent.certificate().fields.reference;
    let leaf_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: sub_issuer,
            serial: Serial::new(701).unwrap(),
        },
        issuer_kid: sub_key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&CLIENT_SEED),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x55; 32]),
        subject: Subject::User(Uid::new(1001).unwrap()),
    };
    let leaf = BundledCertificate::sign(leaf_fields, &groups(&[0, 1]), &sub_seed).unwrap();
    let credential = ParsedCredential::new(leaf, Some(parent)).unwrap();
    let done = server_done_for(&credential, &[0, 1], [0x44; 32], [0x33; 32], 7);
    let result = segmented::user_result(&done).unwrap();
    let id = &result.identity;
    assert_eq!(id.domain, domain);
    assert_eq!(id.issuer_id, sub_issuer);
    assert_eq!(id.issuer_kid, sub_key.kid);
    assert_eq!(id.serial.get(), 701);
    assert_eq!(id.parent, Some(parent_ref));
    assert_eq!(id.delegated_parent_serial, 501);
    assert_eq!(id.uid, Some(Uid::new(1001).unwrap()));
    assert_eq!(id.credential, credential.to_bytes().unwrap());
    assert_eq!(result.credential.leaf().fields.reference.issuer_id, sub_issuer);
}

#[test]
fn node_credential_is_not_a_user_result() {
    let public = X25519.pubkey_from_secret(&CLIENT_SEED);
    let credential = node_credential(public);
    let done = server_done_for(&credential, &[0], [0x44; 32], [0x33; 32], 7);
    let id = segmented::server_done_identity(&done).unwrap();
    assert!(matches!(id.principal, Principal::Node(..)));
    assert_eq!(id.uid, None);
    assert_eq!(id.principal_uid, 0);
    assert!(segmented::user_result(&done).is_err());
}

#[test]
fn server_done_rejects_old_magics_and_tampered_identity() {
    let (done, _) = good_server_done();
    let bytes = done.to_vec();
    let cred_at = bytes
        .windows(8)
        .position(|w| w == b"R9CRED\0\0")
        .expect("credential magic");
    for (at, old) in [
        (80usize, b"R9GRANT2".as_slice()),
        (cred_at, b"R9CRED02".as_slice()),
    ] {
        let mut bad = bytes.clone();
        bad[at..at + 8].copy_from_slice(old);
        assert!(Body::new(Kind::ServerDone, bad.clone()).is_err());
        if let Ok(body) = Body::new(Kind::ServerDone, bad) {
            assert!(segmented::server_done_identity(&body).is_err());
        }
    }
    for at in [32, 80 + 12, 80 + 16, 80 + 32, 80 + 48, 80 + 56, 80 + 64, 80 + 80] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        if let Ok(body) = Body::new(Kind::ServerDone, bad) {
            assert!(segmented::server_done_identity(&body).is_err(), "offset {at}");
        }
    }
}

#[test]
fn groups_are_full_width_sets_not_masks() {
    let wide = (1u64 << 40) + 7;
    let required = groups(&[1, wide, u64::MAX]);
    let mut have = groups(&[0, 1, wide, u64::MAX]);
    let done = good_server_done().0;
    let result = segmented::user_result(&done).unwrap();
    let mut identity = MeshIdentity::from(&result.identity);
    identity.effective = have.clone();
    assert!(require_groups(&identity, &required).is_ok());
    have.remove(wide);
    identity.effective = have;
    let err = require_groups(&identity, &required).unwrap_err();
    assert!(err.contains(&wide.to_string()), "{err}");
    assert!(!err.contains("0x"), "{err}");
}

fn session_pair() -> (MeshSession, MeshSession, UnixStream, UnixStream) {
    let (cs, ss) = UnixStream::pair().unwrap();
    let done = good_server_done().0;
    let result = segmented::user_result(&done).unwrap();
    let identity = MeshIdentity::from(&result.identity);
    let h0 = [0x55; 32];
    let secret = [0x44; 32];
    let client = MeshSession::new(Role::Client, identity.clone(), 65_536, h0, secret);
    let server = MeshSession::new(Role::Server, identity, 65_536, h0, secret);
    (client, server, cs, ss)
}

#[test]
fn the_sealed_stream_carries_both_ways_and_ends() {
    let (c, s, cs, ss) = session_pair();
    let (mut cr, mut cw) = c.sealed(cs.try_clone().unwrap(), cs).split();
    let (mut sr, mut sw) = s.sealed(ss.try_clone().unwrap(), ss).split();
    let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    let sent = big.clone();
    let writer = thread::spawn(move || {
        cw.write_all(&sent).unwrap();
        cw.close_write().unwrap();
        cw
    });
    let mut got = Vec::new();
    sr.read_to_end(&mut got).unwrap();
    assert_eq!(got, big);
    let _cw = writer.join().unwrap();
    sw.write_all(b"reply").unwrap();
    sw.close_write().unwrap();
    let mut back = Vec::new();
    cr.read_to_end(&mut back).unwrap();
    assert_eq!(back, b"reply");
}

#[test]
fn private_chunks_remain_raw_after_rekey() {
    use crypto::lane::{Direction, MeshLane};
    use r9term_proto::mux::{MuxError, SealedAeadMux, read_lane_frame};

    let (c, s, cs, ss) = session_pair();
    let h0 = s.h0();
    let secret = [0x44; 32];
    let mut strict = SealedAeadMux::bootstrap(
        &secret,
        &h0,
        Direction::ServerToClient,
        Direction::ClientToServer,
        s.msize,
        false,
    );
    let mut wire = Vec::new();
    let mut writer = c.sealed(cs, &mut wire).writer;
    writer.set_rekey_after(3);
    let mut expected = Vec::new();
    for n in [17, 1, 15, 16, 4095, 4096, 4097] {
        let mut chunk = vec![0xff; n];
        chunk[n - 1] = 0;
        writer.write_all(&chunk).unwrap();
        expected.extend_from_slice(&chunk);
    }
    writer.close_write().unwrap();
    drop(writer);
    let mut packet = vec![0; s.msize as usize];
    let (lane, size) = read_lane_frame(&mut &wire[..], &mut packet, s.msize).unwrap().unwrap();
    assert_eq!((lane, packet[4], size), (MeshLane::Metadata, 118, 76 + 17));
    assert!(matches!(strict.open(lane, &mut packet[..size]), Err(MuxError::SizeMismatch)));

    let mut reader = s.sealed(&wire[..], ss).reader;
    let mut received = Vec::new();
    reader.read_to_end(&mut received).unwrap();
    assert_eq!(received, expected);
    assert_eq!(reader.generation(), 2);
}

#[test]
fn tampered_and_replayed_packets_are_refused() {
    let (c, s, cs, ss) = session_pair();
    let mut tap = Vec::new();
    let mut w = c.sealed(cs.try_clone().unwrap(), &mut tap).writer;
    w.write_all(b"once").unwrap();
    drop(w);
    let mut twice = tap.clone();
    twice.extend_from_slice(&tap);
    let mut r = s.sealed(&twice[..], ss).reader;
    let mut buf = [0u8; 8];
    assert_eq!(r.read(&mut buf).unwrap(), 4);
    assert!(r.read(&mut buf).is_err());
    drop(cs);

    let (c, s, cs, ss) = session_pair();
    let mut frame = Vec::new();
    let mut w = c.sealed(cs.try_clone().unwrap(), &mut frame).writer;
    w.write_all(b"hello").unwrap();
    drop(w);
    drop(s);
    drop(ss);
    frame[3] ^= 1;
    let (c2, s2, _cs, _ss) = session_pair();
    let _ = c2;
    let mut r = s2.sealed(&frame[..], &mut Vec::new()).reader;
    assert!(r.read(&mut buf).is_err());
    assert!(r.read(&mut buf).is_err());
}
