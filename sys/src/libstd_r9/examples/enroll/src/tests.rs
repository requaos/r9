//! Canonical enrollment core tests: real canonical bundles and CRLs with an
//! in-memory factotum control surface.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use ds::idset64::IdSet64;
use factotum::login::FactotumIo;
use r9term_proto::enrollment::{
    EnrollmentQr, ParsedBundle, WrappedPsk, encode_bundle, psk_wrap_pad,
};

use super::*;

const DOM: &str = "lab.r9";
const ROOT_SEED: [u8; 32] = [0x11; 32];
const DEVICE_SECRET: [u8; 32] = [0x42; 32];
const GATEWAY_SECRET: [u8; 32] = [0x31; 32];
const TOKEN: [u8; 32] = [0xA5; 32];
const PSK: [u8; 32] = [0x41; 32];
const UID: u64 = (1 << 53) + 1;

fn domain() -> Domain {
    Domain::from_name(DOM)
}

fn pin() -> RootPin {
    RootPin {
        domain: domain(),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
        },
    }
}

fn credential(subject: Subject, serial: u64, secret: &[u8; 32]) -> ParsedCredential {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: domain(),
            issuer_id: pin().key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(secret),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x77; 32]),
        subject,
    };
    let groups = IdSet64::from_sorted_unique(&[0, 64, (1 << 32) + 1]).unwrap();
    ParsedCredential::new(BundledCertificate::sign(fields, &groups, &ROOT_SEED).unwrap(), None)
        .unwrap()
}

fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn canonical_bundle() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let user = credential(Subject::User(Uid::new(UID).unwrap()), 42, &DEVICE_SECRET);
    let gateway = credential(Subject::Node, 7, &GATEWAY_SECRET);
    let device_pub = X25519.pubkey_from_secret(&DEVICE_SECRET);
    let pad = psk_wrap_pad(&TOKEN, &device_pub);
    let mut wrapped = [0u8; 32];
    for i in 0..32 {
        wrapped[i] = PSK[i] ^ pad[i];
    }
    let bytes = encode_bundle(&pin(), 5, 120, &user, &gateway, Some(WrappedPsk(wrapped))).unwrap();
    let user_bytes = user.to_bytes().unwrap();
    let gateway_bytes = gateway.to_bytes().unwrap();
    let crl = CrlFields { seq: 9, min_valid_epoch: 1, current_epoch: 5 }
        .sign(&pin(), &IdSet64::new(), &[], &ROOT_SEED)
        .unwrap();
    (bytes, user_bytes, gateway_bytes, crl)
}

fn online_uri() -> String {
    EnrollmentQr::online(
        pin(),
        DOM,
        "tcp!10.0.0.1!564",
        X25519.pubkey_from_secret(&GATEWAY_SECRET),
        TOKEN,
        "tcp!10.0.0.2!5640",
    )
    .unwrap()
    .to_uri()
    .to_string()
}

#[derive(Default)]
struct MockIo {
    pending: bool,
    lines: Rc<RefCell<Vec<String>>>,
}

impl MockIo {
    fn pending_pub(&self) -> [u8; 32] {
        X25519.pubkey_from_secret(&DEVICE_SECRET)
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl FactotumIo for MockIo {
    fn ctl_write(&mut self, line: &str) -> Result<(), String> {
        self.lines.borrow_mut().push(line.to_string());
        if line.contains("!priv?") {
            self.pending = true;
        }
        Ok(())
    }

    fn ctl_read(&mut self) -> Result<String, String> {
        if self.pending {
            Ok(format!(
                "key proto=mesh_id dom={DOM} role=enroll pub={} !priv?\n",
                Self::hex(&self.pending_pub())
            ))
        } else {
            Ok(String::new())
        }
    }

    fn rpc_open(&mut self) -> Result<usize, String> {
        Ok(0)
    }

    fn rpc(&mut self, _conv: usize, _request: &[u8]) -> Result<Vec<u8>, String> {
        Err("never called".into())
    }
}

struct BundleClaim(Vec<u8>);

impl Claim for BundleClaim {
    fn claim(&mut self, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
        Ok(self.0.clone())
    }
}

#[test]
fn keygen_and_pending_pub_are_canonical_mesh_id_operations() {
    let mut io = MockIo::default();
    let public = keygen(&mut io, DOM, false).unwrap();
    assert_eq!(public, X25519.pubkey_from_secret(&DEVICE_SECRET));
    assert_eq!(pending_pub(&mut io, DOM).unwrap(), Some(public));
    assert!(io.lines.borrow()[0].contains(&format!("key proto=mesh_id dom={DOM} !priv?")));
}

#[test]
fn canonical_online_bundle_verifies_and_installs_before_the_gateway_dial() {
    let (bundle, user_bytes, _gateway_bytes, crl) = canonical_bundle();
    let now = epoch_now();
    let opts = Options {
        role: Role::User,
        name: Some("alice".into()),
        force: false,
        crl: Some(CrlSource { bytes: crl, published_unix: now, path: Some("/crl".into()) }),
        epoch: None,
        vault: None,
    };
    let mut io = MockIo::default();
    let mut claim = BundleClaim(bundle.clone());
    let err = enroll(
        &mut io,
        &online_uri(),
        &opts,
        &mut claim,
        |_: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
            Err("stop before handshake".into())
        },
    )
    .unwrap_err();
    assert!(err.contains("gateway tcp!10.0.0.1!564"), "{err}");
    let lines = io.lines.borrow();
    let install = lines
        .iter()
        .find(|line| line.starts_with("key proto=mesh_id") && line.contains(" cred="))
        .expect("canonical credential install");
    assert!(install.contains(&MockIo::hex(&user_bytes)), "exact canonical user credential");
    assert!(!install.contains("R9CRED02"));
}

#[test]
fn canonical_bundle_binds_full_width_user_and_rejects_old_uris() {
    let (bundle, _, _, _) = canonical_bundle();
    let parsed = ParsedBundle::from_bytes(&bundle).unwrap();
    assert_eq!(parsed.user_credential().leaf().fields.reference.serial.get(), 42);
    assert_eq!(
        parsed.user_credential().leaf().fields.subject,
        Subject::User(Uid::new(UID).unwrap())
    );
    assert!(matches!(
        parsed.user_credential().leaf().fields.subject,
        Subject::User(_)
    ));
    assert!(bundle.starts_with(b"R9ENROL\0"));
    assert_eq!(
        parsed.user_credential().leaf().fields.node_id().0,
        crypto::mac::node_id_from_pubkey(&X25519.pubkey_from_secret(&DEVICE_SECRET))
    );
    let now = epoch_now();
    let opts = Options {
        role: Role::User,
        name: None,
        force: false,
        crl: Some(CrlSource {
            bytes: CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 5 }
                .sign(&pin(), &IdSet64::new(), &[], &ROOT_SEED)
                .unwrap(),
            published_unix: now,
            path: None,
        }),
        epoch: None,
        vault: None,
    };
    let mut io = MockIo::default();
    let mut claim = BundleClaim(bundle.clone());
    for uri in ["r9enroll://v1/AAAA", "r9enroll://v2/AAAA", "r9enroll://AAAA"] {
        let err = enroll(
            &mut io,
            uri,
            &opts,
            &mut claim,
            |_: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
                Ok(std::io::Cursor::new(Vec::new()))
            },
        )
        .unwrap_err();
        assert!(err.contains("invite refused"), "{uri}: {err}");
    }
    assert_eq!(
        parsed.user_credential().leaf().fields.static_x25519_pub,
        X25519.pubkey_from_secret(&DEVICE_SECRET)
    );
    assert_eq!(
        parsed.gateway_credential().leaf().fields.static_x25519_pub,
        X25519.pubkey_from_secret(&GATEWAY_SECRET)
    );
}

#[test]
fn rejects_old_bundle_magics_and_labels() {
    let (_, _, _, crl) = canonical_bundle();
    let now = epoch_now();
    let opts = Options {
        role: Role::Node,
        name: None,
        force: false,
        crl: Some(CrlSource { bytes: crl, published_unix: now, path: None }),
        epoch: None,
        vault: None,
    };
    let mut io = MockIo::default();
    let mut old = vec![0u8; 500];
    old[..5].copy_from_slice(b"R9EB1");
    let mut claim = BundleClaim(old);
    let err = enroll(
        &mut io,
        &online_uri(),
        &opts,
        &mut claim,
        |_: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
            Ok(std::io::Cursor::new(Vec::new()))
        },
    )
    .unwrap_err();
    assert!(err.contains("bundle refused") || err.contains("certificate refused"), "{err}");
    assert!(io.lines.borrow().iter().all(|line| !line.contains(" cert=") && !line.contains(" cred=")));

    let mut interim = vec![0u8; 704];
    interim[..8].copy_from_slice(b"R9ENROL2");
    let mut claim = BundleClaim(interim);
    let err = enroll(
        &mut io,
        &online_uri(),
        &opts,
        &mut claim,
        |_: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
            Ok(std::io::Cursor::new(Vec::new()))
        },
    )
    .unwrap_err();
    assert!(err.contains("bundle refused"), "{err}");
}

#[test]
fn factotum_install_rejects_unmatched_anchor() {
    let mut io = MockIo::default();
    let anchor = Anchor { dom: DOM.into(), pin: pin() };
    assert!(anchor_needed(&mut io, &anchor).unwrap());
}
