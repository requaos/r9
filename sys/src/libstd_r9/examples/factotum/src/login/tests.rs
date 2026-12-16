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
}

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
}

/// A factotum served in-process, seen through [`FactotumIo`].
struct Local {
    fs: FactotumFs<TestEnv>,
    sysuser: &'static str,
    convs: Vec<Fid<FsState>>,
}

impl Local {
    fn new(owner: &'static str, files: Files) -> Local {
        let env = TestEnv { rng: 0x5eed_1234, files, caphashes: Vec::new() };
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

fn crl(serials: &[u32]) -> Vec<u8> {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign(&DalekEd25519, &CA, 1, 2, 0, &hash_auth_domain(DOM), &s, &u);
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

#[test]
fn a_stale_crl_warns_but_allows_local_login_and_mesh_service_stays_refused() {
    let mut f = files(&[("alice", 1001, USER)], &[]);
    f.0.remove("/adm/mesh/revoked.roar");
    let mut io = terminal(f);
    let mut host = FakeHost::default();
    let ok = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap();
    assert!(ok.crl_stale);
    assert_eq!(host.hostowner.as_deref(), Some("alice"));
    assert!(io.ctl_read().unwrap().contains("crl=stale"));
    // The same factotum refuses to serve a mesh handshake without its CRL.
    io.ctl_write(&format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&NODE))).unwrap();
    let s = io.rpc_open().unwrap();
    assert_eq!(
        io.rpc(s, format!("start proto=noise_ik role=server dom={DOM}").as_bytes()).unwrap(),
        b"ok"
    );
    let c = io.rpc_open().unwrap();
    let node = hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&NODE)));
    let rs = hex(&X25519.pubkey_from_secret(&NODE));
    io.ctl_write(&format!("key proto=mesh_peer dom={DOM} node={node} rs={rs}")).unwrap();
    let start = format!("start proto=noise_ik role=client dom={DOM} node={node}");
    assert_eq!(io.rpc(c, start.as_bytes()).unwrap(), b"ok");
    let msg1 = io.rpc(c, b"read").unwrap();
    let mut w = b"write ".to_vec();
    w.extend_from_slice(&msg1[9..]);
    let reply = String::from_utf8_lossy(&io.rpc(s, &w).unwrap()).into_owned();
    assert!(reply.contains("CRL read failed"), "{reply}");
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
         key proto=mesh_crl dom={DOM} path=/adm/mesh/revoked.roar\n",
        hex(&DalekEd25519.pubkey_from_seed(&ca))
    );
    let users = "1000:glenda::\ng0:staff::glenda\n";
    let sig = SignedUsersHeader::sign(&DalekEd25519, &ca, 1, 1, DOM, users.as_bytes());
    let empty = RoaringSet::new().to_bytes();
    let crl_header =
        SignedCrlHeader::sign(&DalekEd25519, &ca, 1, 1, 1, &hash_auth_domain(DOM), &empty, &empty);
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
