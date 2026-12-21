//! Login flows over two in-process factotums, a fake vault store and fake
//! `#c` files.

use std::collections::HashMap;

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, RoaringSet,
    SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use crypto::userdir::SignedUsersHeader;
use r9_9p::{Fid, Handler, ORDWR, Qid};

use super::*;
use crate::env::Env;
use crate::fs::{FactotumConfig, FactotumFs, QRPC};
use crate::rpc::{FsState, read_key_list};
use crate::vault::{TEST_KDF, seal};
use crate::wire::{TICKETLEN, TICKREQLEN};

const DOM: &str = "r9";
const CA: [u8; 32] = [0x11; 32];
const ALICE: [u8; 32] = [0x21; 32];
const NODE: [u8; 32] = [0x31; 32];
const USERS: &str = "1001:alice::\n1002:bob::\ng0:staff::alice\n";

#[derive(Default)]
struct Files(HashMap<String, Vec<u8>>);

struct TestEnv {
    rng: u32,
    files: Files,
    caphashes: Vec<[u8; 20]>,
    /// The wall clock and every file's mtime (seconds since 1970).
    now: u64,
    mtime: u64,
}

const NOW: u64 = 1_800_000_000;
const DAY: u64 = crypto::crl::EPOCH_SECS;

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst.iter_mut() {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            *b = self.rng as u8;
        }
    }
    fn register_caphash(&mut self, hash: &[u8; 20]) -> bool {
        self.caphashes.push(*hash);
        true
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.files.0.get(path).cloned().ok_or_else(|| format!("{path}: file does not exist"))
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.files.0.insert(path.to_string(), data.to_vec());
        Ok(())
    }
    fn now_unix(&self) -> u64 {
        self.now
    }
    fn file_mtime(&mut self, path: &str) -> Option<u64> {
        self.files.0.contains_key(path).then_some(self.mtime)
    }
}

/// A factotum served in-process, seen through [`FactotumIo`].
struct Local {
    fs: FactotumFs<TestEnv>,
    sysuser: &'static str,
    convs: Vec<Fid<FsState>>,
}

impl Local {
    fn new(owner: &'static str, files: Files) -> Local {
        let env = TestEnv {
            rng: 0x5eed_1234,
            files,
            caphashes: Vec::new(),
            now: NOW,
            mtime: NOW - 3600,
        };
        Local {
            fs: FactotumFs::new(FactotumConfig::new(owner), env),
            sysuser: owner,
            convs: Vec::new(),
        }
    }
}

impl FactotumIo for Local {
    fn ctl_write(&mut self, line: &str) -> Result<(), String> {
        self.fs.ctl_write(line)
    }
    fn ctl_read(&mut self) -> Result<String, String> {
        let mut fss = FsState::new(self.sysuser.to_string());
        let mut out = vec![0u8; 16384];
        let n = read_key_list(self.fs.ring(), self.sysuser, false, &mut fss, &mut out);
        Ok(String::from_utf8_lossy(&out[..n]).into_owned())
    }
    fn rpc_open(&mut self) -> Result<usize, String> {
        let mut fid = Fid::new(self.convs.len() as u32 + 100);
        fid.uid = self.sysuser.as_bytes().to_vec();
        fid.qid = Qid { r#type: Qid::QTFILE, vers: 0, path: QRPC };
        self.fs.open(&mut fid, ORDWR)?;
        self.convs.push(fid);
        Ok(self.convs.len() - 1)
    }
    fn rpc(&mut self, conv: usize, request: &[u8]) -> Result<Vec<u8>, String> {
        let fid = &mut self.convs[conv];
        self.fs.write(fid, 0, request)?;
        let mut buf = vec![0u8; 4096];
        let n = self.fs.read(fid, 0, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}

#[derive(Default)]
struct FakeHost {
    hostowner: Option<String>,
}

impl TerminalHost for FakeHost {
    fn write_hostowner(&mut self, user: &str) -> Result<(), String> {
        self.hostowner = Some(user.to_string());
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn cert(seed: [u8; 32], serial: u32, uid: u32, flags: u8) -> String {
    let public = X25519.pubkey_from_secret(&seed);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = 1u64.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOM);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, &CA);
    hex(&cert.to_bytes())
}

fn login_keys() -> String {
    format!(
        "# public login keys\nkey proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}\nkey proto=mesh_users dom={DOM} path=/adm/mesh/users\nkey proto=mesh_crl dom={DOM} path=/adm/mesh/revoked.roar\n",
        hex(&DalekEd25519.pubkey_from_seed(&CA))
    )
}

/// The epoch the test CRLs publish (the certificates are valid 1..=100).
const EPOCH: u16 = 5;

fn crl(serials: &[u32]) -> Vec<u8> {
    crl_at(2, EPOCH, serials)
}

fn crl_at(seq: u64, epoch: u16, serials: &[u32]) -> Vec<u8> {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &CA,
        1,
        seq,
        0,
        epoch,
        &hash_auth_domain(DOM),
        &s,
        &u,
    );
    let mut out = h.to_bytes().to_vec();
    out.extend_from_slice(&s);
    out.extend_from_slice(&u);
    out
}

/// The machine's files: directory, signature, CRL and the users' vaults.
fn files(vaults: &[(&str, u32, u8)], revoked: &[u32]) -> Files {
    let mut f = Files::default();
    let sig = SignedUsersHeader::sign(&DalekEd25519, &CA, 1, 1, DOM, USERS.as_bytes());
    f.0.insert("/adm/mesh/users".into(), USERS.as_bytes().to_vec());
    f.0.insert("/adm/mesh/users.sig".into(), sig.to_bytes().to_vec());
    f.0.insert("/adm/mesh/revoked.roar".into(), crl(revoked));
    for (user, uid, flags) in vaults {
        let lines = format!(
            "key proto=mesh_id role=client dom={DOM} !priv={} cert={}\n",
            hex(&ALICE),
            cert(ALICE, 9, *uid, *flags)
        );
        let vault = seal(b"correct horse", lines.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
        f.0.insert(vault_path(user), vault);
    }
    f
}

const USER: u8 = CertFlags::NODE | CertFlags::USER;

fn terminal(files: Files) -> Local {
    let mut io = Local::new("glenda", files);
    load_public_keys(&mut io, &login_keys()).unwrap();
    io
}

#[test]
fn terminal_login_unlocks_then_sets_the_hostowner() {
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    let mut host = FakeHost::default();
    let ok = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap();
    assert_eq!(ok, LoginOk { user: "alice".into(), crl_stale: false });
    assert_eq!(host.hostowner.as_deref(), Some("alice"));
    let listing = io.ctl_read().unwrap();
    assert!(listing.contains("proto=mesh_id") && listing.contains("user=alice"), "{listing}");
    assert!(!listing.contains(&hex(&ALICE)), "the key never leaves factotum");
}

#[test]
fn wrong_passphrase_or_no_vault_is_login_incorrect_and_sets_nothing() {
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    let mut host = FakeHost::default();
    let keys = io.fs.ring().len();
    for (user, pass) in [("alice", "wrong"), ("bob", "correct horse"), ("al ice", "x"), ("", "x")] {
        assert_eq!(
            terminal_login(&mut io, &mut host, user, pass),
            Err(LoginError::Incorrect),
            "{user}"
        );
    }
    assert_eq!(io.fs.ring().len(), keys);
    assert_eq!(host.hostowner, None);
    assert_eq!(LoginError::Incorrect.to_string(), "login incorrect");
}

#[test]
fn unlisted_user_node_cert_and_revoked_cert_are_refused() {
    let mut host = FakeHost::default();
    // carol's vault holds uid 4011, which the directory does not list.
    let mut io = terminal(files(&[("carol", 4011, USER)], &[]));
    let err = terminal_login(&mut io, &mut host, "carol", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotInDirectory("carol".into()));
    assert_eq!(err.to_string(), "carol: not in the domain user directory");
    // bob typing his name over alice's uid is not bob.
    let mut io = terminal(files(&[("bob", 1001, USER)], &[]));
    let err = terminal_login(&mut io, &mut host, "bob", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotInDirectory("bob".into()));

    let mut io = terminal(files(&[("alice", 1001, CertFlags::NODE)], &[]));
    let err = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotUser("alice".into()));

    let mut io = terminal(files(&[("alice", 1001, USER)], &[9]));
    let err = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::Revoked("alice".into()));
    assert_eq!(host.hostowner, None, "no refusal sets the hostowner");
}

/// Add a server identity and a peer for it, then try to serve and to dial:
/// the two replies to `start`.
fn serve_and_dial(io: &mut Local) -> (String, String) {
    io.ctl_write(&format!(
        "key proto=mesh_id role=server dom={DOM} !priv={} cert={}",
        hex(&NODE),
        cert(NODE, 2, 0, CertFlags::NODE)
    ))
    .unwrap();
    let node = hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&NODE)));
    let rs = hex(&X25519.pubkey_from_secret(&NODE));
    io.ctl_write(&format!("key proto=mesh_peer dom={DOM} node={node} rs={rs}")).unwrap();
    let s = io.rpc_open().unwrap();
    let serve = io.rpc(s, format!("start proto=noise_ik role=server dom={DOM}").as_bytes());
    let c = io.rpc_open().unwrap();
    let dial = io.rpc(c, format!("start proto=noise_ik role=client dom={DOM} node={node}").as_bytes());
    let text = |r: Result<Vec<u8>, String>| String::from_utf8_lossy(&r.unwrap()).into_owned();
    (text(serve), text(dial))
}

#[test]
fn a_stale_crl_warns_but_allows_local_login_and_mesh_service_stays_refused() {
    // Unreadable.
    let mut f = files(&[("alice", 1001, USER)], &[]);
    f.0.remove("/adm/mesh/revoked.roar");
    let mut io = terminal(f);
    let mut host = FakeHost::default();
    let ok = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap();
    assert!(ok.crl_stale);
    assert_eq!(host.hostowner.as_deref(), Some("alice"));
    assert!(io.ctl_read().unwrap().contains("crl=stale"));
    let (serve, dial) = serve_and_dial(&mut io);
    assert!(serve.contains("CRL read failed") && serve.contains("mesh serving refused"), "{serve}");
    assert!(dial.contains("CRL read failed") && dial.contains("mesh dials refused"), "{dial}");

    // Verified but three days old (the wall-clock sanity check), and a CRL
    // that publishes no epoch: the same local-only answer.
    for (raw, mtime, why) in [
        (crl(&[]), NOW - 3 * DAY, "72 hours old"),
        (crl_at(2, 0, &[]), NOW - 3600, "publishes no epoch"),
    ] {
        let mut f = files(&[("alice", 1001, USER)], &[]);
        f.0.insert("/adm/mesh/revoked.roar".into(), raw);
        let mut io = terminal(f);
        io.fs.env_mut().mtime = mtime;
        let ok = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
        assert!(ok.crl_stale, "{why}");
        let (serve, dial) = serve_and_dial(&mut io);
        assert!(serve.contains(why) && serve.contains("mesh serving refused"), "{serve}");
        assert!(dial.contains(why) && dial.contains("mesh dials refused"), "{dial}");
    }

    // Fresh: no warning, and the same factotum serves and dials.
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    let ok = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    assert!(!ok.crl_stale);
    assert_eq!(serve_and_dial(&mut io), ("ok".to_string(), "ok".to_string()));
}

#[test]
fn a_rolled_back_crl_is_refused_and_the_last_verified_view_is_kept() {
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    io.fs.env_mut().files.0.insert("/adm/mesh/revoked.roar".into(), crl_at(7, 9, &[]));
    assert!(serve_and_dial(&mut io).0 == "ok");
    let listing = io.ctl_read().unwrap();
    assert!(listing.contains("proto=mesh_crl") && listing.contains("seq=7") && listing.contains("epoch=9"), "{listing}");
    // An older file put back: by seq, then a newer seq with an older epoch.
    for raw in [crl_at(6, 9, &[9]), crl_at(8, 8, &[9])] {
        io.fs.env_mut().files.0.insert("/adm/mesh/revoked.roar".into(), raw);
        let unlocked = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse");
        // The rolled-back file revokes alice, but it is refused and the
        // last verified view (which does not) is used, marked by its age.
        assert!(unlocked.is_ok(), "{unlocked:?}");
    }
    // A newer CRL revokes.
    io.fs.env_mut().files.0.insert("/adm/mesh/revoked.roar".into(), crl_at(9, 10, &[9]));
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::Revoked("alice".into()));
}

#[test]
fn a_certificate_expired_at_the_published_epoch_is_refused() {
    // The certificates expire after epoch 100; the CRL publishes 101.
    let mut f = files(&[("alice", 1001, USER)], &[]);
    f.0.insert("/adm/mesh/revoked.roar".into(), crl_at(3, 101, &[]));
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("Expired { current: 101, expires: 100 }")), "{err:?}");
    // The mesh_ca epoch= floor alone (no CRL epoch yet) expires it too.
    let mut f = files(&[("alice", 1001, USER)], &[]);
    f.0.insert("/adm/mesh/revoked.roar".into(), crl_at(3, 0, &[]));
    let mut io = Local::new("glenda", f);
    load_public_keys(&mut io, &login_keys().replace("epoch=1", "epoch=101")).unwrap();
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("Expired")), "{err:?}");
}

#[test]
fn delkey_by_user_or_uid_drops_every_key_the_login_loaded() {
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    let public = io.fs.ring().len();
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    let listing = io.ctl_read().unwrap();
    assert!(listing.contains("user=alice uid=1001"), "{listing}");
    assert!(io.fs.ring().len() > public);
    io.ctl_write("delkey user=alice").unwrap();
    assert_eq!(io.fs.ring().len(), public, "only the public login keys remain");
    assert!(io.ctl_write("delkey user=alice").is_err(), "Harvey: found no keys to delete");
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    io.ctl_write("delkey uid=1001").unwrap();
    assert_eq!(io.fs.ring().len(), public);
}

#[test]
fn vault_wifi_keys_load_untagged_and_survive_login_delkey() {
    let mut f = files(&[("alice", 1001, USER)], &[]);
    let lines = format!(
        "key proto=mesh_id role=client dom={DOM} !priv={} cert={}\nkey proto=pass service=wifi essid='Lab Net' user=wifi !password='s3cret'\n",
        hex(&ALICE),
        cert(ALICE, 9, 1001, USER)
    );
    let vault = seal(b"correct horse", lines.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
    f.0.insert(vault_path("alice"), vault);
    let mut io = terminal(f);
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    let listing = io.ctl_read().unwrap();
    assert!(listing.contains("proto=mesh_id") && listing.contains("user=alice uid=1001"), "{listing}");
    let wifi_line = listing.lines().find(|l| l.contains("service=wifi")).expect("wifi listed");
    assert!(
        wifi_line.contains("essid='Lab Net'") && wifi_line.contains("user=wifi") && wifi_line.contains("!password?"),
        "{wifi_line}"
    );
    assert!(!wifi_line.contains("user=alice") && !wifi_line.contains("uid="), "{wifi_line}");
    assert!(!listing.contains("s3cret"), "secret never listed: {listing}");

    io.ctl_write("delkey user=alice").unwrap();
    let listing = io.ctl_read().unwrap();
    assert!(!listing.contains("proto=mesh_id"), "mesh login key removed: {listing}");
    assert!(
        listing.contains("service=wifi") && listing.contains("essid='Lab Net'"),
        "saved wifi key survives session cleanup: {listing}"
    );
    let c = io.rpc_open().unwrap();
    assert_eq!(
        io.rpc(c, b"start proto=pass service=wifi essid='Lab Net' user=wifi").unwrap(),
        b"ok"
    );
    assert_eq!(io.rpc(c, b"read").unwrap(), b"ok wifi s3cret");
}

#[test]
fn public_key_loading_refuses_secrets() {
    let mut io = Local::new("glenda", Files::default());
    assert!(load_public_keys(&mut io, "key proto=mesh_id dom=r9 !priv=00\n").is_err());
    assert!(load_public_keys(&mut io, "unlock vault=/x !passphrase=y\n").is_err());
    assert_eq!(io.fs.ring().len(), 0);
}

#[test]
fn console_login_mints_a_hostowner_to_user_capability() {
    // The console's own factotum: the machine principal, its node cert.
    let mut host = Local::new("bootes", files(&[], &[]));
    load_public_keys(&mut host, &login_keys()).unwrap();
    host.ctl_write(&format!(
        "key proto=mesh_id role=server dom={DOM} !priv={} cert={}",
        hex(&NODE),
        cert(NODE, 2, 0, CertFlags::NODE)
    ))
    .unwrap();
    // A fresh per-user factotum, with only the public login keys.
    let mut user = Local::new("bootes", files(&[("alice", 1001, USER)], &[]));
    load_public_keys(&mut user, &login_keys()).unwrap();

    let login = console_login(&mut user, &mut host, "alice", "correct horse").unwrap();
    assert!(login.cap.starts_with("bootes@alice@"), "{}", login.cap);
    assert_eq!(host.fs.env().caphashes.len(), 1, "the host factotum registers the cap");
    assert!(
        !host.ctl_read().unwrap().contains("user=alice"),
        "the user's key stays in its factotum"
    );

    let mut user = Local::new("bootes", files(&[("alice", 1001, USER)], &[]));
    load_public_keys(&mut user, &login_keys()).unwrap();
    assert_eq!(console_login(&mut user, &mut host, "alice", "nope"), Err(LoginError::Incorrect));
}

/// The desktop images' test-only mesh identity (`xtask/fixtures/desktop/mesh`):
/// a public, reproducible CA and one user, `glenda` (uid 1000), whose vault
/// passphrase is `glenda`.  Like the retired `glenda:glenda` file it is a
/// release-local credential: replace it (auth/enroll, step 6) before the
/// machine meets an untrusted network.
fn desktop_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    use crate::vault::KdfParams;
    use crypto::mac::blake3_hash;
    let ca = blake3_hash(b"r9 desktop test-only CA seed");
    let seed = blake3_hash(b"r9 desktop test-only glenda mesh_id seed");
    let public = X25519.pubkey_from_secret(&seed);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = CertFlags::NODE | CertFlags::USER;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = u16::MAX.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = 1u32.to_le_bytes();
    cert.principal_uid_le = 1000u32.to_le_bytes();
    cert.groups_mask_le = 1u64.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOM);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, &ca);

    let keys = format!(
        "# Public mesh login keys for the desktop's TEST-ONLY domain (login step 5).\n\
         # fbcons and auth/login load these into factotum; secrets live only in vaults.\n\
         key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}\n\
         key proto=mesh_users dom={DOM} path=/adm/mesh/users\n\
         key proto=mesh_crl dom={DOM} path=/n/dom/{DOM}/revoked.roar\n",
        hex(&DalekEd25519.pubkey_from_seed(&ca))
    );
    let users = "1000:glenda::\ng0:staff::glenda\n";
    let sig = SignedUsersHeader::sign(&DalekEd25519, &ca, 1, 1, DOM, users.as_bytes());
    let empty = RoaringSet::new().to_bytes();
    let crl_header = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &ca,
        1,
        1,
        1,
        1,
        &hash_auth_domain(DOM),
        &empty,
        &empty,
    );
    let mut crl = crl_header.to_bytes().to_vec();
    crl.extend_from_slice(&empty);
    crl.extend_from_slice(&empty);
    let line = format!(
        "key proto=mesh_id role=client dom={DOM} !priv={} cert={}\n",
        hex(&seed),
        hex(&cert.to_bytes())
    );
    let nonce_src = blake3_hash(b"r9 desktop test-only vault salt and nonce");
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&nonce_src[..16]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&nonce_src[16..28]);
    // A light Argon2id cost: the evidence VM runs it under TCG emulation.
    let kdf = KdfParams { m_kib: 8 * 1024, t: 1, p: 1 };
    let vault = seal(b"glenda", line.as_bytes(), kdf, salt, nonce).unwrap();
    vec![
        ("login.keys", keys.into_bytes()),
        ("users", users.as_bytes().to_vec()),
        ("users.sig", sig.to_bytes().to_vec()),
        ("revoked.roar", crl),
        ("glenda.vault", vault),
    ]
}

fn fixture_dir() -> std::path::PathBuf {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let root = examples.ancestors().nth(4).unwrap();
    root.join("xtask/fixtures/desktop/mesh")
}

/// `cargo test --lib regenerate_desktop_login_fixtures -- --ignored`
#[test]
#[ignore]
fn regenerate_desktop_login_fixtures() {
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in desktop_fixtures() {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

#[test]
fn the_committed_desktop_fixtures_are_current_and_glenda_logs_in() {
    let mut f = Files::default();
    let mut keys = String::new();
    for (name, bytes) in desktop_fixtures() {
        let committed = std::fs::read(fixture_dir().join(name)).expect("fixture present");
        assert_eq!(committed, bytes, "{name} is stale: rerun regenerate_desktop_login_fixtures");
        match name {
            "login.keys" => keys = String::from_utf8(bytes).unwrap(),
            "glenda.vault" => {
                f.0.insert(vault_path("glenda"), bytes);
            }
            "revoked.roar" => {
                // termrc's auth/crlsync installs the image's CRL here.
                f.0.insert(format!("/n/dom/{DOM}/revoked.roar"), bytes);
            }
            other => {
                f.0.insert(format!("/adm/mesh/{other}"), bytes);
            }
        }
    }
    let mut io = Local::new("glenda", f);
    load_public_keys(&mut io, &keys).unwrap();
    let mut host = FakeHost::default();
    assert_eq!(terminal_login(&mut io, &mut host, "glenda", "wrong"), Err(LoginError::Incorrect));
    let ok = terminal_login(&mut io, &mut host, "glenda", "glenda").unwrap();
    assert!(!ok.crl_stale);
    assert_eq!(host.hostowner.as_deref(), Some("glenda"));
}

// --- The login-session supervisor (login step 9) ---

use crate::supervise::{
    CrlFile, ProcFs, Procs, Supervisor, Verdict, end_session, supervise, watched_from_ctl,
};
use crypto::cert::CertError;
use std::time::Duration;

/// A fake `/proc/<pid>` with `notepg`, `ctl` and `status`.
fn fake_proc(name: &str, pid: u32) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("factotum-sup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["notepg", "ctl", "status"] {
        std::fs::write(dir.join(f), b"").unwrap();
    }
    root
}

/// [`ProcFs`] that records each write and lets the leader die on `hangup`
/// when `obeys_hangup`.
struct Recording {
    fs: ProcFs,
    log: Vec<String>,
    obeys_hangup: bool,
}

impl Recording {
    fn take(&mut self, pid: u32, file: &str) {
        let path = self.fs.0.join(pid.to_string()).join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        self.log.push(format!("{file} {text}"));
        std::fs::write(&path, b"").unwrap();
    }
}

impl Procs for Recording {
    fn post_group(&mut self, pid: u32, note: &str) -> Result<(), String> {
        self.fs.post_group(pid, note)?;
        self.take(pid, "notepg");
        if note == "hangup" && self.obeys_hangup {
            std::fs::remove_file(self.fs.0.join(pid.to_string()).join("status")).unwrap();
        }
        Ok(())
    }
    fn ctl(&mut self, pid: u32, msg: &str) -> Result<(), String> {
        self.fs.ctl(pid, msg)?;
        self.take(pid, "ctl");
        Ok(())
    }
    fn alive(&mut self, pid: u32) -> bool {
        self.fs.alive(pid)
    }
}

fn logged_in() -> (Local, usize) {
    let mut io = terminal(files(&[("alice", 1001, USER)], &[]));
    let public = io.fs.ring().len();
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    (io, public)
}

fn supervisor(io: &mut Local) -> Supervisor {
    let watched = watched_from_ctl(&io.ctl_read().unwrap(), "alice").unwrap();
    assert_eq!(watched.crl_path.as_deref(), Some("/adm/mesh/revoked.roar"));
    assert_eq!((watched.floor.seq, watched.floor.epoch), (2, EPOCH), "factotum's record");
    Supervisor::new(watched)
}

#[test]
fn revocation_mid_session_deletes_the_keys_and_hangs_up_the_note_group() {
    let (mut io, public) = logged_in();
    let mut sup = supervisor(&mut io);
    let fresh = NOW - 60;
    assert_eq!(sup.check(Some(&crl(&[])), fresh, NOW), Verdict::Ok);

    let why = match sup.check(Some(&crl_at(3, EPOCH, &[9])), fresh, NOW) {
        Verdict::End(why) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why, CertError::RevokedSerial(9));
    let root = fake_proc("revoke", 42);
    let mut procs = Recording { fs: ProcFs(root.clone()), log: Vec::new(), obeys_hangup: true };
    let log = end_session(&mut io, &mut procs, sup.principal(), 42, &why, Duration::from_secs(5));
    assert_eq!(io.fs.ring().len(), public, "every key the login loaded is gone");
    assert_eq!(procs.log, ["notepg hangup"], "the group obeyed hangup; no kill");
    assert_eq!(log[0], "alice: certificate RevokedSerial(9); ending session 42");
    assert!(log.contains(&"delkey user=alice".to_string()), "{log:?}");
    assert!(log.contains(&"hangup note group 42".to_string()), "{log:?}");

    // A session that ignores hangup is killed after the grace period.
    let (mut io, _) = logged_in();
    let sup = supervisor(&mut io);
    let root = fake_proc("stubborn", 43);
    let mut procs = Recording { fs: ProcFs(root), log: Vec::new(), obeys_hangup: false };
    let log = end_session(&mut io, &mut procs, sup.principal(), 43, &why, Duration::from_millis(20));
    assert_eq!(procs.log, ["notepg hangup", "notepg kill", "ctl kill"]);
    assert!(log.contains(&"kill 43".to_string()), "{log:?}");
}

#[test]
fn expiry_at_a_newer_epoch_ends_the_session_and_a_stale_or_rolled_back_crl_does_not() {
    let (mut io, _) = logged_in();
    let mut sup = supervisor(&mut io);
    // Three days without a refreshed CRL: stale, logged, the session goes on.
    match sup.check(Some(&crl(&[])), NOW - 3 * DAY, NOW) {
        Verdict::Stale(why) => assert!(why.contains("72 hours old"), "{why}"),
        other => panic!("{other:?}"),
    }
    // An older CRL (one that does not revoke) is refused, never installed.
    match sup.check(Some(&crl_at(1, EPOCH, &[])), NOW, NOW) {
        Verdict::Stale(why) => assert!(why.contains("CrlStaleSequence"), "{why}"),
        other => panic!("{other:?}"),
    }
    // A newer CRL at epoch 101: the certificate (valid to 100) has expired.
    assert_eq!(
        sup.check(Some(&crl_at(4, 101, &[])), NOW, NOW),
        Verdict::End(CertError::Expired { current: 101, expires: 100 })
    );
    // Once seen, epoch 101 stays: an epoch-100 CRL is a rollback.
    assert_eq!(
        sup.check(Some(&crl_at(5, 100, &[])), NOW, NOW),
        Verdict::End(CertError::Expired { current: 101, expires: 100 })
    );
}

struct Sequence(Vec<Vec<u8>>);

impl CrlFile for Sequence {
    fn read(&mut self) -> (Option<Vec<u8>>, u64) {
        let next = if self.0.len() > 1 { self.0.remove(0) } else { self.0[0].clone() };
        (Some(next), NOW - 60)
    }
}

#[test]
fn the_supervisor_loop_acts_on_the_first_crl_that_revokes() {
    let (mut io, public) = logged_in();
    let sup = supervisor(&mut io);
    let root = fake_proc("loop", 44);
    let mut procs = Recording { fs: ProcFs(root), log: Vec::new(), obeys_hangup: true };
    let mut lines = Vec::new();
    let ended = supervise(
        sup,
        &mut Sequence(vec![crl(&[]), crl(&[]), crl_at(3, EPOCH, &[9])]),
        &mut io,
        &mut procs,
        44,
        Duration::from_millis(1),
        Duration::from_millis(20),
        || NOW,
        || false,
        |l| lines.push(l.to_string()),
    );
    assert!(ended);
    assert_eq!(lines[0], "alice: certificate RevokedSerial(9); ending session 44");
    assert_eq!(procs.log, ["notepg hangup"]);
    assert_eq!(io.fs.ring().len(), public);

    // A leader that is gone ends supervision without touching anything.
    let (mut io, public_plus) = logged_in();
    let sup = supervisor(&mut io);
    let root = fake_proc("gone", 45);
    std::fs::remove_file(root.join("45/status")).unwrap();
    let mut procs = Recording { fs: ProcFs(root), log: Vec::new(), obeys_hangup: true };
    let keys = io.fs.ring().len();
    let ended = supervise(
        sup,
        &mut Sequence(vec![crl_at(3, EPOCH, &[9])]),
        &mut io,
        &mut procs,
        45,
        Duration::from_millis(1),
        Duration::ZERO,
        || NOW,
        || false,
        |_| {},
    );
    assert!(!ended && procs.log.is_empty() && io.fs.ring().len() == keys && keys > public_plus);
}

#[test]
fn the_console_session_names_its_factotum_for_newns() {
    let env = session_env("ada", "factotum.ada.42");
    assert_eq!(env[3], ("factotum", "/srv/factotum.ada.42".to_string()));
    assert_eq!(
        env[..3],
        [
            ("service", "con".to_string()),
            ("user", "ada".to_string()),
            ("home", "/usr/ada".to_string()),
        ]
    );
}

#[test]
fn the_supervisor_ends_a_session_whose_delegated_issuer_is_revoked() {
    use crypto::cert::authority_binding_id;
    let sub_seed = [0x55; 32];
    let sub_sign = DalekEd25519.pubkey_from_seed(&sub_seed);
    let sub_x = X25519.pubkey_from_secret(&[0x56; 32]);
    let mut sub = MeshCert::empty();
    sub.version = MESH_CERT_VERSION;
    sub.cert_flags = CertFlags::AUTHORITY;
    sub.valid_from_epoch_le = 1u16.to_le_bytes();
    sub.expires_epoch_le = 100u16.to_le_bytes();
    sub.issuer_key_id_le = 1u16.to_le_bytes();
    sub.serial_id_le = 502u32.to_le_bytes();
    sub.principal_uid_le = 1006u32.to_le_bytes();
    sub.groups_mask_le = u64::MAX.to_le_bytes();
    sub.domain_hash = hash_auth_domain(DOM);
    sub.node_id = authority_binding_id(&sub_x, &sub_sign);
    sub.static_x25519_pub = sub_x;
    sub.sign_in_place(&DalekEd25519, &CA);
    let listing = format!(
        "{}key proto=mesh_id dom={DOM} user=alice cert={} subca={} subca_pub={}\n",
        login_keys(),
        cert(ALICE, 9, 1001, USER),
        hex(&sub.to_bytes()),
        hex(&sub_sign)
    );
    let mut sup = Supervisor::new(watched_from_ctl(&listing, "alice").unwrap());
    assert_eq!(sup.principal().issuers, vec![sub]);
    assert_eq!(sup.check(Some(&crl(&[])), NOW - 60, NOW), Verdict::Ok);
    assert_eq!(
        sup.check(Some(&crl_at(3, EPOCH, &[502])), NOW - 60, NOW),
        Verdict::End(CertError::RevokedSerial(502))
    );
}
