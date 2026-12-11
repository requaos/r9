//! The `exportfs` pins: the `9P2000.aead` bootstrap with `Rversion`'s
//! `epoch[2]`, the sealed base 9P dispatch, and the O(1) CRL check
//! (DIST-15 Part A).

use crypto::cert::{CertError, MeshCert, RoaringCrl, RoaringSet};
use crypto::key::Key;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SimpleVfs,
    verify_active_cap_entry,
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
        &body(&Msg::Tversion { msize: 8192, version: port::chan::VERSION_AEAD.to_vec() }),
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
    let session = session.expect("the final Tread finishes the session");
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
    let mut reply = server
        .handle_packet(&mut packet, vfs, 0)
        .expect("the server handles")
        .expect("the server replies");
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
fn exportfs_bootstrap_and_sealed_attach_walk_read() {
    let mut server = ServerBootstrapDriver::new(7, TransportConfig::default());
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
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
    let mut cert = MeshCert::empty();
    cert.serial_id_le = 9u32.to_le_bytes();
    cert.principal_uid_le = 1001u32.to_le_bytes();
    let revoked = RoaringCrl {
        serials: RoaringSet::from_values([9u32]),
        uids: RoaringSet::from_values([1001u32]),
        min_valid_epoch: 0,
    };
    assert_eq!(verify_active_cap_entry(&revoked, &cert), Err(CertError::RevokedSerial(9)));
    let uid_only = RoaringCrl {
        serials: RoaringSet::from_values([]),
        uids: RoaringSet::from_values([1001u32]),
        min_valid_epoch: 0,
    };
    assert_eq!(verify_active_cap_entry(&uid_only, &cert), Err(CertError::RevokedPrincipal(1001)));
    cert.serial_id_le = 10u32.to_le_bytes();
    cert.principal_uid_le = 1002u32.to_le_bytes();
    assert_eq!(verify_active_cap_entry(&revoked, &cert), Ok(()));
}
