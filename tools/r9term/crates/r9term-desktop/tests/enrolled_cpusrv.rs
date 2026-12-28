//! Canonical desktop enrollment/profile reconnect and phase-1 bootstrap.

use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use ds::idset64::IdSet64;
use r9term_desktop::cli::EnrollOptions;
use r9term_desktop::enroll::enroll_interactive;
use r9term_desktop::profile::ProfileStore;
use r9term_desktop::session::{SessionConfig, run_phase1};
use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, encode_bundle};

const ROOT_SEED: [u8; 32] = [0x11; 32];
const ROOT_ISSUER: [u8; 16] = [0x11; 16];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const PSK: [u8; 32] = [0; 32];
const DOMAIN: &str = "lab.r9";
const ENDPOINT: &str = "tcp!127.0.0.1!17010";
const WIDE_GROUP: u64 = (1u64 << 53) + 1;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("r9term-cpusrv-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn root_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ROOT_ISSUER).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
        },
    }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn credential(
    root: &RootPin,
    subject: Subject,
    serial: u64,
    public: [u8; 32],
    groups: &[u64],
    beacon_seed: &[u8; 32],
) -> ParsedCredential {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: root.domain,
            issuer_id: root.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: root.key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(beacon_seed),
        subject,
    };
    let leaf = BundledCertificate::sign(fields, &set(groups), &ROOT_SEED).unwrap();
    ParsedCredential::new(leaf, None).unwrap()
}

fn crl_state() -> CrlState {
    let pin = root_pin();
    let fields = CrlFields { seq: 1, current_epoch: 1, min_valid_epoch: 1 };
    let bytes = fields.sign(&pin, &set(&[]), &[], &ROOT_SEED).unwrap();
    CrlState::restore(VerifiedCrl::verify(&bytes, &pin, 1_000_000).unwrap())
}

fn server_ordered(listener: TcpListener) {
    let (mut conn, _) = listener.accept().unwrap();
    let mut magic = [0u8; 8];
    conn.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"r9mesh\0\0");
    let read_str = |conn: &mut TcpStream| -> String {
        let mut len = [0u8; 2];
        conn.read_exact(&mut len).unwrap();
        let mut bytes = vec![0u8; u16::from_le_bytes(len) as usize];
        conn.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(read_str(&mut conn), "/mnt/cpu");
    assert_eq!(read_str(&mut conn), "glenda");
    let mut len = [0u8; 4];
    conn.read_exact(&mut len).unwrap();
    let mut msg1 = vec![0u8; u32::from_le_bytes(len) as usize];
    conn.read_exact(&mut msg1).unwrap();

    let pin = root_pin();
    let state = crl_state();
    let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
    let node_cred =
        credential(&pin, Subject::Node, 7, server_pub, &[], &[0x44; 32]).to_bytes().unwrap();
    let server = crypto::noise_ik::Server {
        local: crypto::noise_ik::Local {
            secret: &SERVER_STATIC,
            psk: &PSK,
            credential: &node_cred,
            trust: crypto::noise_ik::Trust { pin: &pin, crl: &state, epoch_floor: 1 },
        },
        foreign: None,
        policy: crypto::noise_ik::Policy { domain: pin.domain, sequence: 1, provider_slot: 0 },
    };
    let (msg2, _) = server
        .respond(
            1_000_000,
            crypto::noise_ik::Secret::new([0x04; 32]),
            crypto::noise_ik::Secret::new([0x44; 32]),
            &msg1,
            |request| {
                let peer = request.peer();
                let certificates =
                    (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
                request.allow(
                    peer.principal(),
                    certificates,
                    0,
                    1,
                    (pin.domain, peer.granted_groups()),
                )
            },
        )
        .unwrap();
    let mut reply = vec![0u8];
    reply.extend_from_slice(&(msg2.len() as u32).to_le_bytes());
    reply.extend_from_slice(&msg2);
    conn.write_all(&reply).unwrap();
}

#[test]
fn canonical_enrolled_profile_loads_and_dials() {
    let temp = TempRoot::new("enrolled");
    let store = ProfileStore::new(&temp.path);
    let identity = store.prepare_identity("my-mac").unwrap();
    let root = root_pin();
    let user = credential(
        &root,
        Subject::User(Uid::new((1u64 << 53) + 1).unwrap()),
        701,
        identity.public_key,
        &[0, 2, WIDE_GROUP],
        &[0x55; 32],
    );
    let gateway = credential(
        &root,
        Subject::Node,
        7,
        X25519.pubkey_from_secret(&SERVER_STATIC),
        &[],
        &[0x44; 32],
    );
    let bytes = encode_bundle(&root, 1, 60, &user, &gateway, None).unwrap();
    let parsed = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = EnrollmentQr::offline(root, DOMAIN, ENDPOINT, &parsed).unwrap();
    let sas = qr.sas_digits();
    let bundle_path = temp.path.join("invite.r9enrol");
    let qr_path = temp.path.join("invite.qr");
    fs::write(&bundle_path, &bytes).unwrap();
    fs::write(&qr_path, qr.to_uri().as_bytes()).unwrap();
    let options = EnrollOptions {
        name: "my-mac".into(),
        user: "glenda".into(),
        expected_domain: None,
        qr_file: Some(qr_path.to_string_lossy().into_owned()),
        bundle: Some(bundle_path.to_string_lossy().into_owned()),
        sas: Some(sas),
        epoch: None,
        width: 1280,
        height: 800,
        no_connect: true,
    };
    let mut output = Vec::new();
    let profile =
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut output).unwrap();
    let loaded = store.load_enrolled("my-mac").unwrap();
    assert_eq!(loaded.login, profile.login);
    let config = SessionConfig::from_enrolled_profile("my-mac", &store).unwrap();
    config.validate().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let join = thread::spawn(move || server_ordered(listener));
    let mut stream = TcpStream::connect(addr).unwrap();
    let secrets = run_phase1(&config, &mut stream).expect("canonical enrolled phase1");
    assert_eq!(secrets.uid, (1u64 << 53) + 1);
    assert_eq!(secrets.serial, 701);
    assert_eq!(secrets.effective_groups, vec![0, 2, WIDE_GROUP]);
    assert_eq!(secrets.negotiated_msize, 65_536);
    assert_eq!(
        secrets.peer_node_id,
        crypto::mac::node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER_STATIC))
    );
    join.join().unwrap();
}
