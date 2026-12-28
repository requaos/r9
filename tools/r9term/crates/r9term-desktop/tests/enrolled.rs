//! Canonical offline enrollment, restrictive profile storage, and persisted
//! reconnect/profile load.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, RootPin, Serial, Subject, Uid,
};
use crypto::mac::blake3_hash;
use crypto::noise_ik::{Dh25519, X25519};
use ds::idset64::IdSet64;
use r9term_desktop::cli::EnrollOptions;
use r9term_desktop::enroll::{
    enroll_interactive, parse_offline_invite, parse_offline_invite_bytes,
};
use r9term_desktop::profile::{
    CLIENT_KEY_FILE, CONFIG_DIR_ENV, ClientIdentity, ENROLLMENT_FILE, EnrolledProfile, ProfileStore,
};
use r9term_desktop::session::{Login, SessionConfig, run_phase1, validate_config};
use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, WrappedPsk, encode_bundle};

const ROOT_SEED: [u8; 32] = [0x11; 32];
const OTHER_ROOT_SEED: [u8; 32] = [0x22; 32];
const ROOT_ISSUER: [u8; 16] = [0x11; 16];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const CLIENT_BEACON_SEED: [u8; 32] = [0x55; 32];
const SERVER_BEACON_SEED: [u8; 32] = [0x44; 32];
const DOMAIN: &str = "lab.r9";
const ENDPOINT: &str = "tcp!10.9.0.1!17010";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("r9term-desktop-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn store(&self) -> ProfileStore {
        ProfileStore::new(&self.path)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn root_pub(seed: &[u8; 32]) -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(seed)
}

fn server_pub() -> [u8; 32] {
    X25519.pubkey_from_secret(&SERVER_STATIC)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn root_pin(seed: &[u8; 32], kid: u16) -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ROOT_ISSUER).unwrap(),
            kid: KeyId::new(kid).unwrap(),
            ed25519_pub: root_pub(seed),
        },
    }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn credential(
    root: &RootPin,
    seed: &[u8; 32],
    subject: Subject,
    serial: u64,
    groups: &[u64],
    public: [u8; 32],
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
    let leaf = BundledCertificate::sign(fields, &set(groups), seed).unwrap();
    ParsedCredential::new(leaf, None).unwrap()
}

fn user_credential(
    root: &RootPin,
    seed: &[u8; 32],
    uid: u64,
    client_pub: [u8; 32],
) -> ParsedCredential {
    credential(
        root,
        seed,
        Subject::User(Uid::new(uid).unwrap()),
        701,
        &[0, 2],
        client_pub,
        &CLIENT_BEACON_SEED,
    )
}

fn gateway_credential(
    root: &RootPin,
    seed: &[u8; 32],
    server_key: [u8; 32],
) -> ParsedCredential {
    credential(
        root,
        seed,
        Subject::Node,
        7,
        &[],
        server_key,
        &SERVER_BEACON_SEED,
    )
}

struct Bundle {
    bytes: Vec<u8>,
    user_cred: Vec<u8>,
    gateway_cred: Vec<u8>,
    qr: EnrollmentQr,
    uri: String,
    sas: u32,
}

fn bundle_with(
    root_seed: &[u8; 32],
    kid: u16,
    client_pub: [u8; 32],
    server_key: [u8; 32],
    endpoint: &str,
    wrapped: Option<WrappedPsk>,
) -> Bundle {
    let root = root_pin(root_seed, kid);
    let user = user_credential(&root, root_seed, 1001, client_pub);
    let gateway = gateway_credential(&root, root_seed, server_key);
    let user_cred = user.to_bytes().unwrap();
    let gateway_cred = gateway.to_bytes().unwrap();
    let bytes = encode_bundle(&root, 1, 60, &user, &gateway, wrapped).unwrap();
    let parsed = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = EnrollmentQr::offline(root, DOMAIN, endpoint, &parsed).unwrap();
    let sas = qr.sas_digits();
    let uri = qr.to_uri().to_string();
    Bundle { bytes, user_cred, gateway_cred, qr, uri, sas }
}

fn valid_bundle(client_pub: [u8; 32], endpoint: &str) -> Bundle {
    bundle_with(&ROOT_SEED, 1, client_pub, server_pub(), endpoint, None)
}

struct Artifacts {
    bundle_path: PathBuf,
    qr_path: PathBuf,
    uri: String,
    sas: u32,
    user_cred: Vec<u8>,
    gateway_cred: Vec<u8>,
    bundle_bytes: Vec<u8>,
}

fn write_artifacts(temp: &TempRoot, name: &str, bundle: &Bundle) -> Artifacts {
    let bundle_path = temp.path.join(format!("{name}.r9enrol"));
    let qr_path = temp.path.join(format!("{name}.qr"));
    fs::write(&bundle_path, &bundle.bytes).unwrap();
    fs::write(&qr_path, bundle.uri.as_bytes()).unwrap();
    Artifacts {
        bundle_path,
        qr_path,
        uri: bundle.uri.clone(),
        sas: bundle.sas,
        user_cred: bundle.user_cred.clone(),
        gateway_cred: bundle.gateway_cred.clone(),
        bundle_bytes: bundle.bytes.clone(),
    }
}

fn enroll_options(
    name: &str,
    bundle: Option<&Path>,
    qr: Option<&Path>,
    sas: Option<u32>,
) -> EnrollOptions {
    EnrollOptions {
        name: name.to_string(),
        user: "glenda".to_string(),
        expected_domain: None,
        qr_file: qr.map(|path| path.to_string_lossy().into_owned()),
        bundle: bundle.map(|path| path.to_string_lossy().into_owned()),
        sas,
        epoch: None,
        width: 1280,
        height: 800,
        no_connect: true,
    }
}

fn make_profile_with(
    temp: &TempRoot,
    store: &ProfileStore,
    name: &str,
    endpoint: &str,
    server_key: [u8; 32],
) -> (ClientIdentity, EnrolledProfile, Artifacts) {
    let identity = store.prepare_identity(name).unwrap();
    let bundle = bundle_with(&ROOT_SEED, 1, identity.public_key, server_key, endpoint, None);
    let artifacts = write_artifacts(temp, name, &bundle);
    let options = enroll_options(
        name,
        Some(&artifacts.bundle_path),
        Some(&artifacts.qr_path),
        Some(artifacts.sas),
    );
    let mut input = Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    let profile = enroll_interactive(&options, store, &mut input, &mut output).unwrap();
    (identity, profile, artifacts)
}

fn make_profile(
    temp: &TempRoot,
    store: &ProfileStore,
    name: &str,
) -> (ClientIdentity, EnrolledProfile, Artifacts) {
    make_profile_with(temp, store, name, ENDPOINT, server_pub())
}

fn rewrite_field(path: &Path, field: &str, value: &str) {
    let text = fs::read_to_string(path).unwrap();
    let mut out = String::new();
    let mut replaced = false;
    for line in text.lines() {
        if let Some((key, _)) = line.split_once('=')
            && key == field
        {
            out.push_str(field);
            out.push('=');
            out.push_str(value);
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert!(replaced, "field {field} not found");
    fs::write(path, out).unwrap();
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn enroll_bundle_and_qr_create_canonical_profile_and_redact_secrets() {
    let temp = TempRoot::new("enroll-canonical");
    let store = temp.store();
    let identity = store.prepare_identity("my-mac").unwrap();
    let bundle = valid_bundle(identity.public_key, "tcp!127.0.0.1!17010");
    let artifacts = write_artifacts(&temp, "my-mac", &bundle);
    let options = enroll_options(
        "my-mac",
        Some(&artifacts.bundle_path),
        Some(&artifacts.qr_path),
        Some(artifacts.sas),
    );
    let mut output = Vec::new();
    let profile =
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    let secret_hex = hex(&*identity.static_secret);
    let psk_hex = hex(&[0u8; 32]);
    assert!(output.contains(&hex(&identity.public_key)));
    assert!(output.contains(&format!("{:03}-{:03}", artifacts.sas / 1000, artifacts.sas % 1000)));
    assert!(!output.contains(&secret_hex));
    assert!(!output.contains(&psk_hex));

    let dir = store.profile_dir("my-mac").unwrap();
    let enrollment = dir.join(ENROLLMENT_FILE);
    let key_file = dir.join(CLIENT_KEY_FILE);
    let key_bytes = fs::read(&key_file).unwrap();
    assert_eq!(key_bytes, identity.static_secret[..]);
    let user_digest = hex(&blake3_hash(&artifacts.user_cred));
    let gateway_digest = hex(&blake3_hash(&artifacts.gateway_cred));
    let user_path = dir.join(&user_digest);
    let gateway_path = dir.join(&gateway_digest);
    assert_eq!(fs::read(&user_path).unwrap(), artifacts.user_cred);
    assert_eq!(fs::read(&gateway_path).unwrap(), artifacts.gateway_cred);

    let enrollment_text = fs::read_to_string(&enrollment).unwrap();
    let expected = format!(
        "domain={DOMAIN}\nuser=glenda\nendpoint=tcp!127.0.0.1!17010\nroot_kid=1\nroot_issuer={}\nroot_ed25519_pub={}\nobserved_epoch=1\nuser_cred={user_digest}\ngateway_cred={gateway_digest}\npsk={psk_hex}\nserver_pub={}\n",
        hex(&ROOT_ISSUER),
        hex(&root_pub(&ROOT_SEED)),
        hex(&server_pub()),
    );
    assert_eq!(enrollment_text, expected);
    for legacy in ["version=", "client_cert=", "edge_cert=", "ca_kid=", "ca_ed25519_pub="] {
        assert!(!enrollment_text.contains(legacy), "{legacy}");
    }
    assert!(!enrollment_text.contains(&secret_hex));
    #[cfg(unix)]
    {
        assert_eq!(mode(store.root()), 0o700);
        assert_eq!(mode(&store.root().join("profiles")), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&key_file), 0o600);
        assert_eq!(mode(&enrollment), 0o600);
        assert_eq!(mode(&user_path), 0o600);
        assert_eq!(mode(&gateway_path), 0o600);
    }

    let loaded = store.load_enrolled("my-mac").unwrap();
    assert_eq!(loaded.login, profile.login);
    assert_eq!(loaded.login.domain, DOMAIN);
    assert_eq!(loaded.login.uname, "glenda");
    assert_eq!(loaded.login.endpoint, "tcp!127.0.0.1!17010");
    assert_eq!(loaded.login.observed_epoch, 1);
    assert_eq!(loaded.login.root_kid, 1);
    assert_eq!(loaded.login.root_issuer, ROOT_ISSUER);
    assert_eq!(loaded.login.root_ed25519_pub, root_pub(&ROOT_SEED));
    assert_eq!(loaded.login.server_pub, server_pub());
    assert_eq!(&*loaded.login.client_static_secret, &*identity.static_secret);
    assert_eq!(loaded.login.user_cred, artifacts.user_cred);
    assert_eq!(loaded.login.gateway_cred, artifacts.gateway_cred);
    assert_eq!(&*loaded.login.psk, &[0u8; 32]);
    assert_eq!(loaded.login.user_cred_digest(), blake3_hash(&artifacts.user_cred));
    let verified = loaded.login.verify().unwrap();
    assert_eq!(verified.uid, 1001);
    assert_eq!(verified.user_serial, 701);
    assert_eq!(verified.gateway_serial, 7);
    assert_eq!(verified.user_groups, vec![0, 2]);
    assert!(verified.gateway_groups.is_empty());
    let user = loaded.login.user_credential().unwrap();
    assert_eq!(user.leaf().fields.static_x25519_pub, identity.public_key);
    let gateway = loaded.login.gateway_credential().unwrap();
    assert_eq!(gateway.leaf().fields.static_x25519_pub, server_pub());
    assert_eq!(gateway.leaf().fields.subject, Subject::Node);

    let debug = format!("{:?}", loaded.login);
    assert!(!debug.contains(&secret_hex));
    assert!(!debug.contains(&psk_hex));
    assert!(debug.contains("<redacted>"));
    let config = SessionConfig::from_enrolled_profile("my-mac", &store).unwrap();
    let config_debug = format!("{config:?}");
    assert!(!config_debug.contains(&secret_hex));
    assert!(!config_debug.contains(&psk_hex));
    assert!(matches!(config.login, Login::Enrolled(_)));
    assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 17010));
    assert_eq!((config.uname.as_str(), config.domain.as_str()), ("glenda", DOMAIN));

    let again = store.prepare_identity("my-mac").unwrap();
    assert_eq!(again.public_key, identity.public_key);
    assert_eq!(&*again.static_secret, &*identity.static_secret);
    assert_eq!(fs::read(&key_file).unwrap(), key_bytes);
    let before = fs::metadata(&key_file).unwrap().modified().unwrap();
    let _ = store.load_enrolled("my-mac").unwrap();
    let after = fs::metadata(&key_file).unwrap().modified().unwrap();
    assert_eq!(before, after);
}

#[test]
fn enroll_accepts_files_and_interactive_prompts_and_refuses_bad_sas() {
    let temp = TempRoot::new("enroll-inputs");
    let store = temp.store();
    let identity = store.prepare_identity("file-mac").unwrap();
    let bundle = valid_bundle(identity.public_key, "tcp!127.0.0.1!17010");
    let artifacts = write_artifacts(&temp, "file-mac", &bundle);
    let bad_sas = (artifacts.sas + 1) % 1_000_000;
    let options = enroll_options(
        "file-mac",
        Some(&artifacts.bundle_path),
        Some(&artifacts.qr_path),
        Some(bad_sas),
    );
    assert!(
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert!(store.load_enrolled("file-mac").is_err());
    let options = enroll_options(
        "file-mac",
        Some(&artifacts.bundle_path),
        Some(&artifacts.qr_path),
        Some(artifacts.sas),
    );
    let profile =
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .unwrap();
    assert_eq!(profile.login.user_credential().unwrap().leaf().fields.static_x25519_pub, identity.public_key);

    let identity_bad = store.prepare_identity("bad-confirm").unwrap();
    let bundle_bad = valid_bundle(identity_bad.public_key, "tcp!127.0.0.1!17010");
    let artifacts_bad = write_artifacts(&temp, "bad-confirm", &bundle_bad);
    let input_bad = format!("{}\n{}\nno\n", artifacts_bad.uri, artifacts_bad.bundle_path.display());
    let options_bad = enroll_options("bad-confirm", None, None, None);
    assert!(
        enroll_interactive(
            &options_bad,
            &store,
            &mut Cursor::new(input_bad.into_bytes()),
            &mut Vec::new()
        )
        .is_err()
    );
    assert!(store.load_enrolled("bad-confirm").is_err());

    let identity2 = store.prepare_identity("path-mac").unwrap();
    let bundle2 = valid_bundle(identity2.public_key, "tcp!127.0.0.1!17010");
    let artifacts2 = write_artifacts(&temp, "path-mac", &bundle2);
    let mut output = Vec::new();
    let input_text = format!(
        "{}\n{}\n{:06}\n",
        artifacts2.qr_path.display(),
        artifacts2.bundle_path.display(),
        artifacts2.sas
    );
    let options = enroll_options("path-mac", None, None, None);
    let mut input = Cursor::new(input_text.into_bytes());
    let profile2 = enroll_interactive(&options, &store, &mut input, &mut output).unwrap();
    assert_eq!(profile2.login.user_credential().unwrap().leaf().fields.static_x25519_pub, identity2.public_key);
    assert!(String::from_utf8(output).unwrap().contains(&hex(&identity2.public_key)));

    let mut wrong_domain = enroll_options(
        "domain-mac",
        Some(&artifacts2.bundle_path),
        Some(&artifacts2.qr_path),
        Some(artifacts2.sas),
    );
    wrong_domain.expected_domain = Some("other.r9".into());
    assert!(
        enroll_interactive(&wrong_domain, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert!(store.load_enrolled("domain-mac").is_err());

    let options = enroll_options(
        "raw-qr-mac",
        Some(&artifacts2.bundle_path),
        None,
        Some(artifacts2.sas),
    );
    let old_qr = temp.path.join("old.qr");
    fs::write(&old_qr, b"R9QR1\x02\x01\x00legacy").unwrap();
    let mut old_options = options.clone();
    old_options.name = "old-qr-mac".into();
    old_options.qr_file = Some(old_qr.to_string_lossy().into_owned());
    assert!(
        enroll_interactive(&old_options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert!(store.load_enrolled("old-qr-mac").is_err());
}

#[test]
fn cancellation_and_mismatch_leave_existing_profile_intact() {
    let temp = TempRoot::new("enroll-cancel");
    let store = temp.store();
    let (identity, profile, _artifacts) = make_profile(&temp, &store, "p");
    let dir = store.profile_dir("p").unwrap();
    let enrollment = dir.join(ENROLLMENT_FILE);
    let key_file = dir.join(CLIENT_KEY_FILE);
    let before_enrollment = fs::read(&enrollment).unwrap();
    let before_key = fs::read(&key_file).unwrap();
    let before_key_mtime = fs::metadata(&key_file).unwrap().modified().unwrap();
    let before_files = list_files(&dir);

    let new_bundle = valid_bundle(identity.public_key, "tcp!127.0.0.1!17011");
    let new_artifacts = write_artifacts(&temp, "new-p", &new_bundle);
    let bad_sas = (new_artifacts.sas + 1) % 1_000_000;
    let options = enroll_options(
        "p",
        Some(&new_artifacts.bundle_path),
        Some(&new_artifacts.qr_path),
        Some(bad_sas),
    );
    assert!(
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert_eq!(fs::read(&enrollment).unwrap(), before_enrollment);
    assert_eq!(fs::read(&key_file).unwrap(), before_key);
    assert_eq!(fs::metadata(&key_file).unwrap().modified().unwrap(), before_key_mtime);
    assert_eq!(list_files(&dir), before_files);
    let loaded = store.load_enrolled("p").unwrap();
    assert_eq!(loaded.login, profile.login);

    let mut tampered = new_artifacts.bundle_bytes.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    let tampered_path = temp.path.join("tampered.r9enrol");
    fs::write(&tampered_path, &tampered).unwrap();
    let options = enroll_options(
        "p",
        Some(&tampered_path),
        Some(&new_artifacts.qr_path),
        Some(new_artifacts.sas),
    );
    assert!(
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert_eq!(fs::read(&enrollment).unwrap(), before_enrollment);
    assert_eq!(fs::read(&key_file).unwrap(), before_key);
    assert_eq!(store.load_enrolled("p").unwrap().login, profile.login);

    let mut wrong_key_login = profile.login.clone();
    wrong_key_login.client_static_secret = zeroize::Zeroizing::new([0x66; 32]);
    assert!(store.save_enrolled("p", &wrong_key_login).is_err());
    assert_eq!(fs::read(&enrollment).unwrap(), before_enrollment);
    assert_eq!(fs::read(&key_file).unwrap(), before_key);
    assert_eq!(store.load_enrolled("p").unwrap().login, profile.login);
}

fn list_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn persisted_reconnect_loads_canonical_profile_without_rotation_and_verifies() {
    let temp = TempRoot::new("reconnect");
    let store = temp.store();
    let (identity, profile, _artifacts) = make_profile(&temp, &store, "my-mac");
    let dir = store.profile_dir("my-mac").unwrap();
    let key_file = dir.join(CLIENT_KEY_FILE);
    let key_before = fs::read(&key_file).unwrap();
    let mtime_before = fs::metadata(&key_file).unwrap().modified().unwrap();

    let restarted = ProfileStore::new(&temp.path);
    let loaded = restarted.load_enrolled("my-mac").unwrap();
    assert_eq!(loaded.login, profile.login);
    assert_eq!(&*loaded.login.client_static_secret, &*identity.static_secret);
    let config = SessionConfig::from_enrolled_profile("my-mac", &restarted).unwrap();
    validate_config(&config).unwrap();
    let verified = loaded.login.verify().unwrap();
    assert_eq!(verified.uid, 1001);
    assert_eq!(verified.user_serial, 701);
    assert_eq!(verified.user_groups, vec![0, 2]);
    assert_eq!(fs::read(&key_file).unwrap(), key_before);
    assert_eq!(fs::metadata(&key_file).unwrap().modified().unwrap(), mtime_before);

    let secret_hex = hex(&*identity.static_secret);
    let mut stream = Cursor::new(Vec::<u8>::new());
    let error = match run_phase1(&config, &mut stream) {
        Ok(_) => panic!("an empty stream cannot complete the canonical bootstrap"),
        Err(error) => error,
    };
    assert!(error.message().contains("bootstrap refused"), "{}", error.message());
    assert!(!error.message().contains("WP4"), "{}", error.message());
    assert!(!error.message().contains(&secret_hex));

    let mut login = profile.login.clone();
    login.client_static_secret = zeroize::Zeroizing::new([0x66; 32]);
    assert!(SessionConfig::from_enrolled_login(login.clone()).is_err());
    login = profile.login.clone();
    login.endpoint = "tcp!*!17010".into();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    let mut login = profile.login.clone();
    login.uname = String::new();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    let mut login = profile.login.clone();
    login.domain = "other.r9".into();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    assert_eq!(&*profile.login.client_static_secret, &*identity.static_secret);

    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.domain = "other.r9".into();
    assert!(validate_config(&config).is_err());
    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.uname = "other".into();
    assert!(validate_config(&config).is_err());
    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.port = 17011;
    assert!(validate_config(&config).is_err());
}

#[test]
fn malformed_tampered_and_old_profiles_are_refused() {
    for case in [
        "server-pub",
        "root-pub",
        "root-issuer",
        "root-kid",
        "user-digest",
        "companion",
        "client-key",
        "malformed",
        "legacy-version",
        "legacy-certs",
        "duplicate",
        "uppercase-hex",
        "unknown",
        "missing",
    ] {
        let root = TempRoot::new(&format!("tamper-{case}"));
        let store = root.store();
        let (identity, profile, artifacts) = make_profile(&root, &store, "p");
        let dir = store.profile_dir("p").unwrap();
        let enrollment = dir.join(ENROLLMENT_FILE);
        let key_file = dir.join(CLIENT_KEY_FILE);
        let user_path = dir.join(hex(&blake3_hash(&artifacts.user_cred)));
        match case {
            "server-pub" => rewrite_field(&enrollment, "server_pub", &hex(&[0x77; 32])),
            "root-pub" => rewrite_field(
                &enrollment,
                "root_ed25519_pub",
                &hex(&root_pub(&OTHER_ROOT_SEED)),
            ),
            "root-issuer" => rewrite_field(&enrollment, "root_issuer", &hex(&[0x22; 16])),
            "root-kid" => rewrite_field(&enrollment, "root_kid", "2"),
            "user-digest" => rewrite_field(&enrollment, "user_cred", &hex(&[0x42; 32])),
            "companion" => {
                let mut bytes = fs::read(&user_path).unwrap();
                bytes[50] ^= 1;
                fs::write(&user_path, bytes).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&user_path, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            "client-key" => {
                fs::write(&key_file, [0x55; 32]).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            "malformed" => {
                fs::write(&enrollment, b"garbage without equals\n").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&enrollment, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            "legacy-version" => {
                let mut text = fs::read_to_string(&enrollment).unwrap();
                text.insert_str(0, "version=1\n");
                fs::write(&enrollment, text).unwrap();
            }
            "legacy-certs" => {
                let text = format!(
                    "version=1\ndomain={DOMAIN}\nuser=glenda\nendpoint={ENDPOINT}\nca_kid=1\nca_ed25519_pub={}\nobserved_epoch=1\nclient_cert={}\nedge_cert={}\npsk={}\nserver_pub={}\n",
                    hex(&root_pub(&ROOT_SEED)),
                    "00".repeat(152),
                    "00".repeat(152),
                    "00".repeat(32),
                    hex(&server_pub()),
                );
                fs::write(&enrollment, text).unwrap();
            }
            "duplicate" => {
                let mut text = fs::read_to_string(&enrollment).unwrap();
                text.push_str(&format!("domain={DOMAIN}\n"));
                fs::write(&enrollment, text).unwrap();
            }
            "uppercase-hex" => rewrite_field(&enrollment, "server_pub", &hex(&server_pub()).to_uppercase()),
            "unknown" => {
                let mut text = fs::read_to_string(&enrollment).unwrap();
                text.push_str("extra=1\n");
                fs::write(&enrollment, text).unwrap();
            }
            "missing" => {
                let text: String = fs::read_to_string(&enrollment)
                    .unwrap()
                    .lines()
                    .filter(|line| !line.starts_with("gateway_cred="))
                    .map(|line| format!("{line}\n"))
                    .collect();
                fs::write(&enrollment, text).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(store.load_enrolled("p").is_err(), "tamper {case} accepted");
        assert!(
            SessionConfig::from_enrolled_profile("p", &store).is_err(),
            "tamper {case} accepted by session"
        );
        let _ = identity;
        let _ = profile;
    }
}

#[test]
fn profile_roundtrips_nonzero_psk_without_exposing_it() {
    let temp = TempRoot::new("psk-profile");
    let store = temp.store();
    let (_identity, profile, _artifacts) = make_profile(&temp, &store, "p");
    let mut login = profile.login.clone();
    login.psk = zeroize::Zeroizing::new([0x09; 32]);
    store.save_enrolled("p", &login).unwrap();
    let loaded = store.load_enrolled("p").unwrap();
    assert_eq!(&*loaded.login.psk, &[0x09; 32]);
    let text = fs::read_to_string(store.profile_dir("p").unwrap().join(ENROLLMENT_FILE)).unwrap();
    assert!(text.contains(&format!("psk={}\n", hex(&[0x09; 32]))));
    let debug = format!("{:?}", loaded.login);
    assert!(!debug.contains(&hex(&[0x09; 32])));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn offline_bundle_validation_refuses_bad_material() {
    let client_pub = X25519.pubkey_from_secret(&[0x21; 32]);
    let bundle = valid_bundle(client_pub, ENDPOINT);
    let invite = parse_offline_invite_bytes(&bundle.uri, &bundle.bytes, None, None)
        .expect("valid bundle");
    assert_eq!(invite.domain, DOMAIN);
    assert_eq!(invite.root_kid, 1);
    assert_eq!(invite.root_issuer, ROOT_ISSUER);
    assert_eq!(invite.root_ed25519_pub, root_pub(&ROOT_SEED));
    assert_eq!(invite.sas_digits, bundle.sas);
    assert_eq!(invite.server_pub, server_pub());
    assert_eq!(&*invite.psk, &[0u8; 32]);
    assert_eq!(invite.endpoint, ENDPOINT);
    assert_eq!(invite.observed_epoch, 1);
    assert_eq!(invite.uid(), 1001);
    assert_eq!(invite.serial(), 701);
    assert_eq!(invite.groups(), &[0, 2]);
    assert_eq!(invite.user_cred, bundle.user_cred);
    assert_eq!(invite.gateway_cred, bundle.gateway_cred);
    assert_eq!(
        invite.user_credential().unwrap().leaf().fields.static_x25519_pub,
        client_pub
    );
    let debug = format!("{invite:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains(&hex(&[0u8; 32])));
    assert!(!debug.contains(&hex(&bundle.user_cred)));

    for bad in ["", "garbage", "r9enroll://v1/", "r9enroll://v2/AAAA", "r9enroll://v1/!!!!"] {
        assert!(
            parse_offline_invite_bytes(bad, &bundle.bytes, None, None).is_err(),
            "{bad}"
        );
    }
    let temp = TempRoot::new("bad-uri");
    let uri_path = temp.path.join("bundle.r9enrol");
    fs::write(&uri_path, &bundle.bytes).unwrap();
    assert!(parse_offline_invite(&bundle.uri, &uri_path, Some("other.r9"), None).is_err());
    assert!(parse_offline_invite(&bundle.uri, &uri_path, None, Some(0)).is_err());
    assert!(parse_offline_invite(&bundle.uri, &uri_path, None, Some(101)).is_err());
    assert!(parse_offline_invite(&bundle.uri, &uri_path, None, Some(1)).is_ok());

    let other = bundle_with(&ROOT_SEED, 1, client_pub, server_pub(), ENDPOINT, None);
    assert!(parse_offline_invite_bytes(&bundle.uri, &other.bytes, None, None).is_ok());

    let mut tampered = bundle.bytes.clone();
    tampered[304] ^= 1;
    let tampered_parsed = ParsedBundle::from_bytes(&tampered).unwrap();
    let tampered_qr =
        EnrollmentQr::offline(root_pin(&ROOT_SEED, 1), DOMAIN, ENDPOINT, &tampered_parsed)
            .unwrap();
    let tampered_uri = tampered_qr.to_uri().to_string();
    let error = parse_offline_invite_bytes(&tampered_uri, &tampered, None, None).unwrap_err();
    assert!(error.message().contains("Signature"), "{}", error.message());

    let wrapped = bundle_with(
        &ROOT_SEED,
        1,
        client_pub,
        server_pub(),
        ENDPOINT,
        Some(WrappedPsk([0xab; 32])),
    );
    let error = parse_offline_invite_bytes(&wrapped.uri, &wrapped.bytes, None, None).unwrap_err();
    assert!(error.message().contains("wrapped PSK"), "{}", error.message());

    let mut old_bundle = bundle.bytes.clone();
    old_bundle[..8].copy_from_slice(b"R9ENROL2");
    assert!(parse_offline_invite_bytes(&bundle.uri, &old_bundle, None, None).is_err());

    let mut old_qr = Vec::new();
    old_qr.extend_from_slice(&bundle.qr.to_bytes()[..]);
    old_qr[..5].copy_from_slice(b"R9QR1");
    old_qr[5] = 2;
    let raw_qr_path = temp.path.join("old-qr.bin");
    fs::write(&raw_qr_path, &old_qr).unwrap();
    let store = temp.store();
    let identity = store.prepare_identity("old-qr").unwrap();
    let mut options = enroll_options(
        "old-qr",
        Some(&uri_path),
        Some(&raw_qr_path),
        Some(bundle.sas),
    );
    let fresh_bundle = valid_bundle(identity.public_key, ENDPOINT);
    let fresh_artifacts = write_artifacts(&temp, "fresh", &fresh_bundle);
    options.bundle = Some(fresh_artifacts.bundle_path.to_string_lossy().into_owned());
    assert!(
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut Vec::new())
            .is_err()
    );
    assert!(store.load_enrolled("old-qr").is_err());

    let ticket_x = X25519.pubkey_from_secret(&[0x31; 32]);
    let ticket = EnrollmentQr::online(
        root_pin(&ROOT_SEED, 1),
        DOMAIN,
        "tcp!10.0.0.1!564",
        ticket_x,
        [0x55; 32],
        "https://enroll.lab.r9/claim",
    )
    .unwrap();
    assert!(parse_offline_invite_bytes(&ticket.to_uri(), &bundle.bytes, None, None).is_err());
}

#[test]
fn cli_enroll_no_connect_uses_env_override_without_rotating_key() {
    let temp = TempRoot::new("cli-enroll");
    let store = temp.store();
    let identity = store.prepare_identity("cli-mac").unwrap();
    let bundle = valid_bundle(identity.public_key, "tcp!127.0.0.1!17010");
    let artifacts = write_artifacts(&temp, "cli-enroll", &bundle);
    let sas_arg = format!("{:06}", artifacts.sas);
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_r9term-desktop"))
            .arg("enroll")
            .arg("--name")
            .arg("cli-mac")
            .arg("--bundle")
            .arg(&artifacts.bundle_path)
            .arg("--qr-file")
            .arg(&artifacts.qr_path)
            .arg("--sas")
            .arg(&sas_arg)
            .arg("--no-connect")
            .env(CONFIG_DIR_ENV, &temp.path)
            .output()
            .expect("run r9term-desktop enroll")
    };
    let first = run();
    assert!(first.status.success(), "stderr: {}", String::from_utf8_lossy(&first.stderr));
    let stdout = String::from_utf8_lossy(&first.stdout);
    let secret_hex = hex(&*identity.static_secret);
    let psk_hex = hex(&[0u8; 32]);
    assert!(stdout.contains(&hex(&identity.public_key)));
    assert!(!stdout.contains(&secret_hex));
    assert!(!stdout.contains(&psk_hex));
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(!stderr.contains(&secret_hex));
    assert!(!stderr.contains(&psk_hex));
    let cli_store = ProfileStore::new(&temp.path);
    let key_file = cli_store.profile_dir("cli-mac").unwrap().join(CLIENT_KEY_FILE);
    let key_bytes = fs::read(&key_file).unwrap();
    assert_eq!(key_bytes, identity.static_secret[..]);
    #[cfg(unix)]
    {
        assert_eq!(mode(&temp.path.join("profiles").join("cli-mac")), 0o700);
        assert_eq!(mode(&key_file), 0o600);
    }
    let loaded = cli_store.load_enrolled("cli-mac").unwrap();
    assert_eq!(
        loaded.login.user_credential().unwrap().leaf().fields.static_x25519_pub,
        identity.public_key
    );

    let second = run();
    assert!(second.status.success(), "stderr: {}", String::from_utf8_lossy(&second.stderr));
    let stdout2 = String::from_utf8_lossy(&second.stdout);
    assert!(stdout2.contains(&hex(&identity.public_key)));
    assert!(!stdout2.contains(&secret_hex));
    assert_eq!(fs::read(&key_file).unwrap(), key_bytes);
}
