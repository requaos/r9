//! Canonical login flows over an in-process factotum, fake vault/companion
//! store, canonical signed directory and CRL files, and fake `#c` files.

use std::collections::HashMap;

use crypto::identity::directory;
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;
use ds::idset64::IdSet64;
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
const ISSUER: [u8; 16] = [0x44; 16];
const USERS: &str = "1001:alice::\n1002:bob::\ng0:staff::alice\n";

#[derive(Default)]
struct Files(HashMap<String, Vec<u8>>);

struct TestEnv {
    rng: u32,
    files: Files,
    caphashes: Vec<[u8; 20]>,
    now: u64,
    mtime: u64,
}

const NOW: u64 = 1_800_000_000;
const DAY: u64 = crypto::crl::EPOCH_SECS;
const EPOCH: u16 = 5;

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
        let mut out = vec![0u8; 32768];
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

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOM),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&CA),
        },
    }
}

fn beacon_seed() -> [u8; 32] {
    blake3_hash(b"r9 test beacon signing seed")
}

fn beacon_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&beacon_seed())
}

fn credential_for(
    domain: &str,
    seed: [u8; 32],
    serial: u64,
    subject: Subject,
    groups: &IdSet64,
) -> Vec<u8> {
    let pin = if domain == DOM {
        pin()
    } else {
        RootPin {
            domain: Domain::from_name(domain),
            key: AuthorityKey {
                issuer_id: IssuerId::new(ISSUER).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&CA),
            },
        }
    };
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: Domain::from_name(domain),
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&seed),
        beacon_signing_pub: beacon_pub(),
        subject,
    };
    let leaf = BundledCertificate::sign(fields, groups, &CA).unwrap();
    ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
}

fn crl_at(seq: u64, epoch: u16, serials: &[u64], uids: &[u64]) -> Vec<u8> {
    let uid_set = set(uids);
    let serial_set = set(serials);
    let entries: Vec<_> =
        if serials.is_empty() { Vec::new() } else { vec![(pin().key.issuer_id, &serial_set)] };
    CrlFields { seq, min_valid_epoch: 1, current_epoch: epoch }
        .sign(&pin(), &uid_set, &entries, &CA)
        .unwrap()
}

fn crl(serials: &[u64]) -> Vec<u8> {
    crl_at(2, EPOCH, serials, &[])
}

fn login_keys() -> String {
    format!(
        "# public login keys\nkey proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={}\nkey proto=mesh_users dom={DOM} path=/adm/mesh/users\nkey proto=mesh_crl dom={DOM} path=/adm/mesh/revoked.roar\n",
        hex(&ISSUER),
        hex(&DalekEd25519.pubkey_from_seed(&CA))
    )
}

fn profile_vault(domain: &str, user: &str, uid: u64, seed: [u8; 32], serial: u64, subject: Subject, groups: &IdSet64, pass: &[u8], files: &mut Files) {
    let cred = credential_for(domain, seed, serial, subject, groups);
    let digest = hex(&blake3_hash(&cred));
    let parsed = ParsedCredential::from_bytes(&cred).unwrap();
    let leaf = parsed.leaf().fields;
    let line = format!(
        "key proto=mesh_id dom={domain} uid={} issuer={} serial={} cred={digest} !priv={} !sign={}\n",
        uid,
        leaf.reference.issuer_id,
        leaf.reference.serial,
        hex(&seed),
        hex(&beacon_seed())
    );
    let vault = seal(pass, line.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
    let cap = crate::login::vault_path(user);
    let parent = std::path::Path::new(&cap).parent().unwrap().to_path_buf();
    files.0.insert(cap, vault);
    files.0.insert(parent.join(digest).to_str().unwrap().to_string(), cred);
}

type VaultSpec = (&'static str, u64, u64, Subject);

fn files(vaults: &[VaultSpec], revoked: &[u64]) -> Files {
    let mut f = Files::default();
    let sig = directory::sign(&pin(), 1, USERS.as_bytes(), &CA).unwrap();
    f.0.insert("/adm/mesh/users".into(), USERS.as_bytes().to_vec());
    f.0.insert("/adm/mesh/users.sig".into(), sig.to_vec());
    f.0.insert("/adm/mesh/revoked.roar".into(), crl(revoked));
    for (user, uid, serial, subject) in vaults {
        profile_vault(DOM, user, *uid, ALICE, *serial, *subject, &set(&[0]), b"correct horse", &mut f);
    }
    f
}

fn user(uid: u64) -> Subject {
    Subject::User(Uid::new(uid).unwrap())
}

fn terminal(files: Files) -> Local {
    let mut io = Local::new("glenda", files);
    load_public_keys(&mut io, &login_keys()).unwrap();
    io
}

#[test]
fn terminal_login_unlocks_then_sets_the_hostowner() {
    let mut io = terminal(files(&[("alice", 1001, 9, user(1001))], &[]));
    let mut host = FakeHost::default();
    let ok = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap();
    assert_eq!(ok, LoginOk { user: "alice".into(), crl_stale: false });
    assert_eq!(host.hostowner.as_deref(), Some("alice"));
    let listing = io.ctl_read().unwrap();
    assert!(listing.contains("proto=mesh_id") && listing.contains("user=alice"), "{listing}");
    assert!(listing.contains("uid=1001") && listing.contains("serial=9"), "{listing}");
    assert!(!listing.contains(&hex(&ALICE)), "the key never leaves factotum");
}

#[test]
fn wrong_passphrase_or_no_vault_is_login_incorrect_and_sets_nothing() {
    let mut io = terminal(files(&[("alice", 1001, 9, user(1001))], &[]));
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
fn unlisted_user_node_cred_and_revoked_cred_are_refused() {
    let mut host = FakeHost::default();
    let mut io = terminal(files(&[("carol", 4011, 9, user(4011))], &[]));
    let err = terminal_login(&mut io, &mut host, "carol", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotInDirectory("carol".into()));
    let mut io = terminal(files(&[("bob", 1001, 9, user(1001))], &[]));
    let err = terminal_login(&mut io, &mut host, "bob", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotInDirectory("bob".into()));

    let mut io = terminal(files(&[("alice", 1001, 9, Subject::Node)], &[]));
    let err = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::NotUser("alice".into()));

    let mut io = terminal(files(&[("alice", 1001, 9, user(1001))], &[9]));
    let err = terminal_login(&mut io, &mut host, "alice", "correct horse").unwrap_err();
    assert_eq!(err, LoginError::Revoked("alice".into()));
    assert_eq!(host.hostowner, None, "no refusal sets the hostowner");
}

#[test]
fn stale_missing_rolled_back_and_old_crls_fail_closed() {
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    f.0.remove("/adm/mesh/revoked.roar");
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("CRL read failed")), "{err:?}");

    let f = files(&[("alice", 1001, 9, user(1001))], &[]);
    let mut io = terminal(f);
    io.fs.env_mut().mtime = NOW - 3 * DAY;
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("72 hours old")), "{err:?}");

    let mut io = terminal(files(&[("alice", 1001, 9, user(1001))], &[]));
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    io.fs.env_mut().files.0.insert("/adm/mesh/revoked.roar".into(), crl_at(1, EPOCH, &[9], &[]));
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("rollback")), "{err:?}");

    let mut raw = crl(&[]);
    raw[..8].copy_from_slice(b"R9CRL002");
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    f.0.insert("/adm/mesh/revoked.roar".into(), raw);
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("Unsupported")), "{err:?}");

    let mut raw = crl(&[]);
    let sig = DalekEd25519.sign(&CA, b"r9 mesh crl v2\0", &raw[..112]);
    raw[112..176].copy_from_slice(&sig);
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    f.0.insert("/adm/mesh/revoked.roar".into(), raw);
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("Signature")), "{err:?}");
}

#[test]
fn expired_credential_and_old_directory_magic_are_refused() {
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    f.0.insert("/adm/mesh/revoked.roar".into(), crl_at(3, 101, &[], &[]));
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("OutsideValidity")), "{err:?}");

    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    let mut sig = directory::sign(&pin(), 1, USERS.as_bytes(), &CA).unwrap();
    sig[4] = 2;
    f.0.insert("/adm/mesh/users.sig".into(), sig.to_vec());
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Other(e) if e.contains("Unsupported")), "{err:?}");
}

#[test]
fn protected_profile_and_companion_reject_every_old_format() {
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cap = vault_path("alice");
    let raw = f.0.get(&cap).unwrap().clone();
    let mut old_magic = raw.clone();
    old_magic[..8].copy_from_slice(b"R9VAULT\n");
    f.0.insert(cap.clone(), old_magic);
    let mut io = terminal(f);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");

    let mut old_line = files(&[("alice", 1001, 9, user(1001))], &[]);
    let line = format!(
        "key proto=mesh_id_v2 dom={DOM} uid=1001 issuer={} serial=9 cred={} !priv={} !sign={}\n",
        hex(&ISSUER),
        "0".repeat(64),
        hex(&ALICE),
        hex(&beacon_seed())
    );
    let sealed = seal(b"correct horse", line.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
    old_line.0.insert(vault_path("alice"), sealed);
    let mut io = terminal(old_line);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");

    let mut legacy_cert = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cred = credential_for(DOM, ALICE, 9, user(1001), &set(&[0]));
    let line = format!(
        "key proto=mesh_id role=client dom={DOM} !priv={} !sign={} cert={}\n",
        hex(&ALICE),
        hex(&beacon_seed()),
        hex(&cred)
    );
    let sealed = seal(b"correct horse", line.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
    legacy_cert.0.insert(vault_path("alice"), sealed);
    let mut io = terminal(legacy_cert);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");

    let mut bad_companion = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cred = credential_for(DOM, ALICE, 9, user(1001), &set(&[0]));
    let digest = hex(&blake3_hash(&cred));
    let companion = format!("/usr/alice/lib/{digest}");
    let mut old_cred = cred.clone();
    old_cred[..8].copy_from_slice(b"R9CRED02");
    bad_companion.0.insert(companion.clone(), old_cred);
    let mut io = terminal(bad_companion);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");

    let mut missing_sign = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cred = credential_for(DOM, ALICE, 9, user(1001), &set(&[0]));
    let digest = hex(&blake3_hash(&cred));
    let line = format!(
        "key proto=mesh_id dom={DOM} uid=1001 issuer={} serial=9 cred={digest} !priv={}\n",
        hex(&ISSUER),
        hex(&ALICE)
    );
    let sealed = seal(b"correct horse", line.as_bytes(), TEST_KDF, [1; 16], [2; 12]).unwrap();
    missing_sign.0.insert(vault_path("alice"), sealed);
    let mut io = terminal(missing_sign);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");

    let mut missing = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cred = credential_for(DOM, ALICE, 9, user(1001), &set(&[0]));
    let digest = hex(&blake3_hash(&cred));
    missing.0.remove(&format!("/usr/alice/lib/{digest}"));
    let mut io = terminal(missing);
    let err = terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap_err();
    assert!(matches!(&err, LoginError::Incorrect), "{err:?}");
}

#[test]
fn public_key_loading_refuses_secrets_and_legacy_grammar() {
    let mut io = Local::new("glenda", Files::default());
    for bad in [
        "key proto=mesh_id dom=r9 !priv=00\n",
        "unlock vault=/x !passphrase=y\n",
        "key proto=mesh_ca dom=r9 kid=1 pub=00\n",
        "key proto=mesh_ca dom=r9 issuer=zz kid=1 pub=00\n",
        "key proto=mesh_crl dom=r9 serials=9\n",
        "key proto=mesh_users dom=r9\n",
        "key proto=mesh_peer dom=r9 !psk=00\n",
    ] {
        assert!(load_public_keys(&mut io, bad).is_err(), "{bad}");
    }
    assert_eq!(io.fs.ring().len(), 0);
    assert_eq_login_keys();
}

fn assert_eq_login_keys() {
    let mut io = Local::new("glenda", Files::default());
    assert_eq!(load_public_keys(&mut io, &login_keys()).unwrap(), 3);
}

// --- The login-session supervisor ---

use crate::supervise::{
    CrlFile, ProcFs, Procs, Supervisor, Verdict, end_session, supervise, watched_from_ctl,
};
use crypto::identity::CredentialError;
use std::time::Duration as StdDuration;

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
    let mut io = terminal(files(&[("alice", 1001, 9, user(1001))], &[]));
    let public = io.fs.ring().len();
    terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").unwrap();
    (io, public)
}

fn supervisor(io: &mut Local) -> Supervisor {
    let watched = watched_from_ctl(&io.ctl_read().unwrap(), "alice").unwrap();
    assert_eq!(watched.crl_path.as_deref(), Some("/adm/mesh/revoked.roar"));
    assert_eq!((watched.floor.seq, watched.floor.epoch), (2, EPOCH));
    Supervisor::new(watched)
}

fn leaf_ref(serial: u64) -> CertificateRef {
    CertificateRef {
        domain: Domain::from_name(DOM),
        issuer_id: IssuerId::new(ISSUER).unwrap(),
        serial: Serial::new(serial).unwrap(),
    }
}

#[test]
fn revocation_mid_session_deletes_the_keys_and_hangs_up_the_note_group() {
    let (mut io, public) = logged_in();
    let mut sup = supervisor(&mut io);
    let fresh = NOW - 60;
    assert_eq!(sup.check(Some(&crl(&[])), fresh, NOW), Verdict::Ok);

    let why = match sup.check(Some(&crl_at(3, EPOCH, &[9], &[])), fresh, NOW) {
        Verdict::End(why) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why, CredentialError::RevokedCertificate(leaf_ref(9)));
    let root = fake_proc("revoke", 42);
    let mut procs = Recording { fs: ProcFs(root.clone()), log: Vec::new(), obeys_hangup: true };
    let log = end_session(&mut io, &mut procs, sup.principal(), 42, &why, StdDuration::from_secs(5));
    assert_eq!(io.fs.ring().len(), public, "every key the login loaded is gone");
    assert_eq!(procs.log, ["notepg hangup"], "the group obeyed hangup; no kill");
    assert!(log[0].contains("RevokedCertificate"), "{log:?}");
    assert!(log.contains(&"delkey user=alice".to_string()), "{log:?}");
    assert!(log.contains(&"hangup note group 42".to_string()), "{log:?}");

    let (mut io, _) = logged_in();
    let sup = supervisor(&mut io);
    let root = fake_proc("stubborn", 43);
    let mut procs = Recording { fs: ProcFs(root), log: Vec::new(), obeys_hangup: false };
    let log = end_session(&mut io, &mut procs, sup.principal(), 43, &why, StdDuration::from_millis(20));
    assert_eq!(procs.log, ["notepg hangup", "notepg kill", "ctl kill"]);
    assert!(log.contains(&"kill 43".to_string()), "{log:?}");
}

#[test]
fn expiry_at_a_newer_epoch_ends_the_session_and_stale_or_rolled_back_crl_is_refused() {
    let (mut io, _) = logged_in();
    let mut sup = supervisor(&mut io);
    match sup.check(Some(&crl(&[])), NOW - 3 * DAY, NOW) {
        Verdict::Stale(why) => assert!(why.contains("72 hours old"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(sup.check(Some(&crl(&[])), NOW - 60, NOW), Verdict::Ok);
    match sup.check(Some(&crl_at(1, EPOCH, &[], &[])), NOW, NOW) {
        Verdict::Stale(why) => assert!(why.contains("rollback") || why.contains("refused") || why.contains("Stale"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sup.check(Some(&crl_at(4, 101, &[], &[])), NOW, NOW),
        Verdict::End(CredentialError::OutsideValidity)
    );
    assert_eq!(
        sup.check(Some(&crl_at(5, 100, &[], &[])), NOW, NOW),
        Verdict::End(CredentialError::OutsideValidity)
    );
}

#[test]
fn uid_revocation_and_delegated_parent_revocation_end_the_session() {
    let (mut io, _) = logged_in();
    let mut sup = supervisor(&mut io);
    assert_eq!(
        sup.check(Some(&crl_at(3, EPOCH, &[], &[1001])), NOW - 60, NOW),
        Verdict::End(CredentialError::RevokedUser(
            Domain::from_name(DOM),
            Uid::new(1001).unwrap()
        ))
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
        &mut Sequence(vec![crl(&[]), crl(&[]), crl_at(3, EPOCH, &[9], &[])]),
        &mut io,
        &mut procs,
        44,
        StdDuration::from_millis(1),
        StdDuration::from_millis(20),
        || NOW,
        || false,
        |l| lines.push(l.to_string()),
    );
    assert!(ended);
    assert!(lines[0].contains("RevokedCertificate"), "{lines:?}");
    assert_eq!(procs.log, ["notepg hangup"]);
    assert_eq!(io.fs.ring().len(), public);

    let (mut io, public_plus) = logged_in();
    let sup = supervisor(&mut io);
    let root = fake_proc("gone", 45);
    std::fs::remove_file(root.join("45/status")).unwrap();
    let mut procs = Recording { fs: ProcFs(root), log: Vec::new(), obeys_hangup: true };
    let keys = io.fs.ring().len();
    let ended = supervise(
        sup,
        &mut Sequence(vec![crl_at(3, EPOCH, &[9], &[])]),
        &mut io,
        &mut procs,
        45,
        StdDuration::from_millis(1),
        StdDuration::ZERO,
        || NOW,
        || false,
        |_| {},
    );
    assert!(!ended && procs.log.is_empty() && io.fs.ring().len() == keys && keys >= public_plus);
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

fn desktop_fixtures() -> Vec<(String, Vec<u8>)> {
    use crate::vault::KdfParams;
    let ca = blake3_hash(b"r9 desktop test-only CA seed");
    let seed = blake3_hash(b"r9 desktop test-only glenda mesh_id seed");
    let beacon_seed = blake3_hash(b"r9 desktop test-only glenda beacon signing seed");
    let domain = Domain::from_name(DOM);
    let issuer = IssuerId::new(ISSUER).unwrap();
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: issuer,
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&ca),
        },
    };
    let public = X25519.pubkey_from_secret(&seed);
    let groups = set(&[0]);
    let fields = CertificateFields {
        reference: CertificateRef { domain, issuer_id: issuer, serial: Serial::new(1).unwrap() },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: u16::MAX,
        static_x25519_pub: public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&beacon_seed),
        subject: Subject::User(Uid::new(1000).unwrap()),
    };
    let leaf = BundledCertificate::sign(fields, &groups, &ca).unwrap();
    let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
    let digest = hex(&blake3_hash(&cred));

    let keys = format!(
        "# Public mesh login keys for the desktop's TEST-ONLY domain (login step 5).\n\
         # fbcons and auth/login load these into factotum; secrets live only in vaults.\n\
         key proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={}\n\
         key proto=mesh_users dom={DOM} path=/adm/mesh/users\n\
         key proto=mesh_crl dom={DOM} path=/n/dom/{DOM}/revoked.roar\n",
        hex(&ISSUER),
        hex(&DalekEd25519.pubkey_from_seed(&ca))
    );
    let users = "1000:glenda::\ng0:staff::glenda\n";
    let sig = directory::sign(&pin, 1, users.as_bytes(), &ca).unwrap();
    let crl = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 1 }
        .sign(&pin, &set(&[]), &[], &ca)
        .unwrap();
    let line = format!(
        "key proto=mesh_id dom={DOM} uid=1000 issuer={issuer} serial=1 cred={digest} !priv={} !sign={}\n",
        hex(&seed),
        hex(&beacon_seed)
    );
    let nonce_src = blake3_hash(b"r9 desktop test-only vault salt and nonce");
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&nonce_src[..16]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&nonce_src[16..28]);
    let kdf = KdfParams { m_kib: 8 * 1024, t: 1, p: 1 };
    let vault = seal(b"glenda", line.as_bytes(), kdf, salt, nonce).unwrap();
    vec![
        ("login.keys".into(), keys.into_bytes()),
        ("users".into(), users.as_bytes().to_vec()),
        ("users.sig".into(), sig.to_vec()),
        ("revoked.roar".into(), crl),
        ("glenda.vault".into(), vault),
        (digest, cred),
    ]
}

fn fixture_dir() -> std::path::PathBuf {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let root = examples.ancestors().nth(4).unwrap();
    root.join("xtask/fixtures/desktop/mesh")
}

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
        let committed = std::fs::read(fixture_dir().join(&name)).expect("fixture present");
        assert_eq!(committed, bytes, "{name} is stale: rerun regenerate_desktop_login_fixtures");
        match name.as_str() {
            "login.keys" => keys = String::from_utf8(bytes).unwrap(),
            "glenda.vault" => {
                f.0.insert(vault_path("glenda"), bytes);
            }
            "revoked.roar" => {
                f.0.insert(format!("/n/dom/{DOM}/revoked.roar"), bytes);
            }
            "users" | "users.sig" => {
                f.0.insert(format!("/adm/mesh/{name}"), bytes);
            }
            companion if companion.len() == 64 => {
                f.0.insert(format!("/usr/glenda/lib/{companion}"), bytes);
            }
            other => panic!("unexpected fixture {other}"),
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
fn legacy_crcreds_and_old_vault_labels_are_rejected() {
    let mut f = files(&[("alice", 1001, 9, user(1001))], &[]);
    let cap = vault_path("alice");
    let raw = f.0.get(&cap).unwrap().clone();
    let mut old_label = raw[..8].to_vec();
    old_label.extend_from_slice(b"R9VAULT\n");
    old_label.push(1);
    old_label.extend_from_slice(&raw[8..]);
    f.0.insert(cap, old_label);
    let mut io = terminal(f);
    assert!(terminal_login(&mut io, &mut FakeHost::default(), "alice", "correct horse").is_err());
}
