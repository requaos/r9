//! Contract B: Wi-Fi credential tuples over proto=pass.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::rc::Rc;

use factotum::env::Env;
use factotum::fs::{FactotumConfig, FactotumFs, QCTL, QLOG, QRPC};
use factotum::rpc::FsState;
use factotum::vault::{KdfParams, seal};
use factotum::wire::{TICKETLEN, TICKREQLEN};
use r9_9p::{
    Fid, Handler, Msg, NOFID, OREAD, ORDWR, Qid, VERSION, read_message, serve, write_message,
};
use r9_cmdlib::{quote, tokenize};

#[derive(Clone, Default)]
struct Shared {
    files: Rc<RefCell<HashMap<String, Vec<u8>>>>,
    debug: Rc<RefCell<Vec<String>>>,
}

struct TestEnv {
    rng: u32,
    shared: Shared,
    writable: bool,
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
    fn register_caphash(&mut self, _hash: &[u8; 20]) -> bool {
        false
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
    fn now_secs(&self) -> u32 {
        1
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.shared
            .files
            .borrow()
            .get(path)
            .cloned()
            .ok_or_else(|| format!("{path}: not found"))
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        if !self.writable {
            return Err("file writes are not available in this environment".into());
        }
        self.shared.files.borrow_mut().insert(path.to_string(), data.to_vec());
        Ok(())
    }
    fn debug_log(&mut self, line: &str) {
        self.shared.debug.borrow_mut().push(line.to_string());
    }
    fn vault_kdf(&self) -> KdfParams {
        KdfParams { m_kib: 64, t: 1, p: 1 }
    }
}

fn new_fs(shared: &Shared, debug: bool) -> FactotumFs<TestEnv> {
    let mut config = FactotumConfig::new("glenda");
    config.debug = debug;
    FactotumFs::new(
        config,
        TestEnv { rng: 0x2026_0721, shared: shared.clone(), writable: true },
    )
}

fn open_file<E: Env>(
    fs: &mut FactotumFs<E>,
    path: u64,
    uid: &str,
    mode: u8,
) -> Fid<FsState> {
    let mut fid = Fid::new(100 + path as u32);
    fid.uid = uid.as_bytes().to_vec();
    fid.qid = Qid { r#type: Qid::QTFILE, vers: 0, path };
    fs.open(&mut fid, mode).expect("open file");
    fid
}

fn ctl_write<E: Env>(fs: &mut FactotumFs<E>, line: &str) -> Result<(), String> {
    let mut fid = open_file(fs, QCTL, "glenda", ORDWR);
    let res = fs.write(&mut fid, 0, line.as_bytes()).map(|_| ());
    fs.clunked(fid);
    res
}

fn ctl_list<E: Env>(fs: &mut FactotumFs<E>) -> String {
    let mut fid = open_file(fs, QCTL, "glenda", OREAD);
    let mut buf = vec![0u8; 16384];
    let n = fs.read(&mut fid, 0, &mut buf).expect("read ctl");
    fs.clunked(fid);
    String::from_utf8(buf[..n].to_vec()).unwrap()
}

fn rpc_fid<E: Env>(fs: &mut FactotumFs<E>) -> Fid<FsState> {
    open_file(fs, QRPC, "glenda", ORDWR)
}

fn rpc_call<E: Env>(fs: &mut FactotumFs<E>, fid: &mut Fid<FsState>, req: &[u8]) -> Vec<u8> {
    fs.write(fid, 0, req).expect("rpc write");
    let mut buf = vec![0u8; 4096];
    let n = fs.read(fid, 0, &mut buf).expect("rpc read");
    buf.truncate(n);
    buf
}

fn read_log<E: Env>(fs: &mut FactotumFs<E>) -> String {
    let mut fid = open_file(fs, QLOG, "glenda", OREAD);
    let mut out = String::new();
    loop {
        let mut buf = vec![0u8; 1024];
        let n = fs.read(&mut fid, 0, &mut buf).expect("read log");
        if n == 0 {
            break;
        }
        out.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    fs.clunked(fid);
    out
}

fn wifi_line(essid: &str, secret: &str) -> String {
    format!(
        "key proto=pass service=wifi essid={} user=wifi !password={}\n",
        quote(essid),
        quote(secret)
    )
}

fn quoted_ctl_line(essid: &str) -> String {
    format!("key proto=pass service=wifi essid={} user=wifi !password?\n", quote(essid))
}

fn start_req(essid: &str) -> Vec<u8> {
    format!("start proto=pass service=wifi essid={} user=wifi", quote(essid)).into_bytes()
}

fn parse_read_reply(reply: &[u8]) -> (String, String) {
    let text = std::str::from_utf8(reply).expect("utf8 reply");
    let rest = text.strip_prefix("ok ").expect("ok reply");
    let words = tokenize(rest).expect("tokenized reply");
    assert_eq!(words.len(), 2, "two residual words: {text:?}");
    (words[0].clone(), words[1].clone())
}

fn seal_vault(lines: &str, passphrase: &str) -> Vec<u8> {
    let kdf = KdfParams { m_kib: 64, t: 1, p: 1 };
    seal(passphrase.as_bytes(), lines.as_bytes(), kdf, [7; 16], [9; 12]).unwrap()
}

#[test]
fn add_list_masks_password_and_never_leaks_secret() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, true);
    let secret = "correct horse battery staple";
    ctl_write(&mut fs, &wifi_line("Cafe Net", secret)).expect("wifi key accepted");

    let listing = ctl_list(&mut fs);
    assert_eq!(listing, quoted_ctl_line("Cafe Net"), "exact masked list line");
    assert!(listing.contains("!password?"));
    assert!(!listing.contains(secret), "secret leaked in ctl list: {listing}");

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(
        rpc_call(&mut fs, &mut fid, format!("start proto=pass service=wifi essid='Cafe Net' user=wifi").as_bytes()),
        b"ok"
    );
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    let (user, got_secret) = parse_read_reply(&reply);
    assert_eq!(user, "wifi");
    assert_eq!(got_secret, secret);

    let log = read_log(&mut fs);
    assert!(!log.is_empty(), "debug logging is active");
    assert!(!log.contains(secret), "secret leaked in factotum log: {log}");
    for line in shared.debug.borrow().iter() {
        assert!(!line.contains(secret), "secret leaked in env debug log: {line}");
    }
}

#[test]
fn rpc_start_missing_key_is_clean_and_retrieves_after_add() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let mut fid = rpc_fid(&mut fs);
    let missing = rpc_call(&mut fs, &mut fid, &start_req("Missing"));
    let missing_text = String::from_utf8_lossy(&missing);
    assert!(
        missing_text.starts_with("needkey ") || missing_text.starts_with("error "),
        "missing key replies cleanly: {missing_text}"
    );
    let after = rpc_call(&mut fs, &mut fid, b"read");
    assert_eq!(after, b"error no current protocol");

    let secret = "s3cret-value";
    ctl_write(&mut fs, &wifi_line("Office", secret)).unwrap();
    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req("Office")), b"ok");
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    assert_eq!(reply, format!("ok wifi {}", quote(secret)).as_bytes());
    let (user, got) = parse_read_reply(&reply);
    assert_eq!((user.as_str(), got.as_str()), ("wifi", secret));
}

#[test]
fn replace_same_essid_replaces_the_secret_without_duplicates() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    ctl_write(&mut fs, &wifi_line("Home", "old-secret")).unwrap();
    ctl_write(&mut fs, &wifi_line("Home", "new-secret")).unwrap();
    assert_eq!(fs.ring().keys().len(), 1, "same essid replaces in place");

    let listing = ctl_list(&mut fs);
    assert_eq!(listing, quoted_ctl_line("Home"));
    assert!(!listing.contains("old-secret") && !listing.contains("new-secret"));

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req("Home")), b"ok");
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    let (_, secret) = parse_read_reply(&reply);
    assert_eq!(secret, "new-secret");
}

#[test]
fn special_character_essid_and_secret_roundtrip_through_quote_and_tokenize() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let essid = "Café '5G' = \"net\" \\ home";
    let secret = "p@ss 'word' = \\ 日本語";
    ctl_write(&mut fs, &wifi_line(essid, secret)).expect("special chars accepted");

    let listing = ctl_list(&mut fs);
    assert_eq!(listing, quoted_ctl_line(essid));
    assert!(!listing.contains(secret));
    let words = tokenize(listing.trim_end()).expect("list tokenizes");
    let mut found_essid = None;
    let mut saw_private = false;
    for word in &words {
        let (name, value) = word.split_once('=').unwrap_or((word.as_str(), ""));
        if name == "essid" {
            found_essid = Some(value.to_string());
        }
        if name == "!password?" {
            saw_private = true;
        }
    }
    assert_eq!(found_essid.as_deref(), Some(essid));
    assert!(saw_private, "private !password? present: {listing}");

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req(essid)), b"ok");
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    let (user, got) = parse_read_reply(&reply);
    assert_eq!(user, "wifi");
    assert_eq!(got, secret);
}

#[test]
fn invalid_wifi_tuples_are_rejected_and_do_not_enter_the_ring() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let good = "key proto=pass service=wifi essid=Good user=wifi !password=goodpw\n";
    ctl_write(&mut fs, good).unwrap();
    let before = ctl_list(&mut fs);

    let bad_lines = [
        // shape and duplicates
        "key proto=pass service=wifi user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid= user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid='' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=alice !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password=''\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password=x !password=y\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password? \n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password=x !psk=y\n".to_string(),
        "key proto=pass service=wifi essid=A essid=B user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi service=wifi essid=A user=wifi !password=x\n".to_string(),
        "key proto=pass proto=pass service=wifi essid=A user=wifi !password=x\n".to_string(),
        "key proto=pass proto=p9sk1 service=wifi essid=A user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi owner=alice !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi force !password=x\n".to_string(),
        "key proto=pass service=wifi essid?=A user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi disabled=by.admin !password=x\n".to_string(),
        // control bytes in essid and secret
        "key proto=pass service=wifi essid='A\tB' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid='A\rB' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid='A\u{1}B' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid='A\u{7f}B' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid='A\nB' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='s\tx'\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='s\rx'\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='s\u{1}x'\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='s\u{7f}x'\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='s\nx'\n".to_string(),
        // NUL injection
        "key proto=pass service=wifi essid='A\0B' user=wifi !password=x\n".to_string(),
        "key proto=pass service=wifi essid=A user=wifi !password='x\0y'\n".to_string(),
    ];
    for line in &bad_lines {
        let res = ctl_write(&mut fs, line);
        assert!(res.is_err(), "invalid wifi tuple accepted: {line:?}");
        let err = res.unwrap_err();
        assert!(!err.contains("goodpw"), "error leaked secret: {err}");
        assert_eq!(ctl_list(&mut fs), before, "ring changed after {line:?}");
    }
    assert_eq!(fs.ring().keys().len(), 1);
    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req("Good")), b"ok");
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    assert_eq!(parse_read_reply(&reply).1, "goodpw");
}

#[test]
fn legacy_pass_keys_without_service_wifi_keep_their_behavior() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    ctl_write(&mut fs, "key proto=pass service=svc1 user=probe !password='top secret'\n").unwrap();
    ctl_write(&mut fs, "key proto=pass user=alice !password=alicepw\n").unwrap();
    let listing = ctl_list(&mut fs);
    assert!(listing.contains("service=svc1") && listing.contains("!password?"));
    assert!(listing.contains("user=alice") && !listing.contains("top secret") && !listing.contains("alicepw"));

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(
        rpc_call(&mut fs, &mut fid, b"start proto=pass service=svc1 user=probe"),
        b"ok"
    );
    let reply = rpc_call(&mut fs, &mut fid, b"read");
    assert_eq!(reply, b"ok probe 'top secret'");

    let err = ctl_write(&mut fs, "delkey proto=pass service=wifi essid=Nope\n").unwrap_err();
    assert!(err.contains("found no keys to delete"), "{err}");
    assert_eq!(fs.ring().keys().len(), 2);
}

#[test]
fn forget_removes_only_the_matching_wifi_key() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let special = "Café 'Net' = \\";
    ctl_write(&mut fs, &wifi_line("Home", "homepw")).unwrap();
    ctl_write(&mut fs, &wifi_line("Office", "officepw")).unwrap();
    ctl_write(&mut fs, &wifi_line(special, "specialpw")).unwrap();
    ctl_write(&mut fs, "key proto=pass service=svc user=bob !password=bobpw\n").unwrap();

    let del = format!("delkey proto=pass service=wifi essid={}\n", quote("Office"));
    ctl_write(&mut fs, &del).expect("delkey office");
    let listing = ctl_list(&mut fs);
    assert!(!listing.contains("essid=Office"), "{listing}");
    assert!(listing.contains("essid=Home") && listing.contains(&quote(special).to_string()));
    assert!(listing.contains("proto=pass service=svc user=bob"), "legacy key untouched");

    let mut fid = rpc_fid(&mut fs);
    let missing = rpc_call(&mut fs, &mut fid, &start_req("Office"));
    let missing = String::from_utf8_lossy(&missing);
    assert!(missing.starts_with("needkey ") || missing.starts_with("error "), "{missing}");

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req("Home")), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut fs, &mut fid, b"read")).1, "homepw");

    let mut fid = rpc_fid(&mut fs);
    assert_eq!(rpc_call(&mut fs, &mut fid, &start_req(special)), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut fs, &mut fid, b"read")).1, "specialpw");

    let err = ctl_write(&mut fs, &del).unwrap_err();
    assert!(err.contains("found no keys to delete"), "{err}");
    assert_eq!(fs.ring().keys().len(), 3);
}

#[test]
fn vault_persists_wifi_add_replace_and_forget_across_restarts() {
    let shared = Shared::default();
    let mesh_line = "key proto=mesh_ca dom=lab.r9 issuer=11111111111111111111111111111111 kid=1 epoch=1 pub=2222222222222222222222222222222222222222222222222222222222222222\n";
    let vault_bytes = seal_vault(&format!("{mesh_line}{}", wifi_line("Existing", "existingpw")), "vault-pass");
    shared.files.borrow_mut().insert("/v/keys".into(), vault_bytes);

    let mut fs = new_fs(&shared, false);
    assert_eq!(fs.unlock_vault("/v/keys", b"vault-pass").unwrap(), 2);
    let listing = ctl_list(&mut fs);
    assert!(listing.contains("proto=mesh_ca") && listing.contains("essid=Existing"), "{listing}");

    // Adding a Wi-Fi key while unlocked rewrites the sealed vault.
    ctl_write(&mut fs, &wifi_line("New Net", "new-secret")).unwrap();
    let raw = shared.files.borrow().get("/v/keys").cloned().unwrap();
    let raw_text = String::from_utf8_lossy(&raw);
    assert!(!raw_text.contains("new-secret") && !raw_text.contains("existingpw"));
    assert!(!raw_text.contains("essid=Existing") && !raw_text.contains("New Net"));

    // Replacing the same SSID persists the new secret too.
    ctl_write(&mut fs, &wifi_line("New Net", "replaced-secret")).unwrap();

    // A restarted factotum unlocking the same file sees mesh + both Wi-Fi keys.
    let mut restarted = new_fs(&shared, false);
    assert_eq!(restarted.unlock_vault("/v/keys", b"vault-pass").unwrap(), 3);
    let listing = ctl_list(&mut restarted);
    assert!(listing.contains("proto=mesh_ca"), "mesh key survives: {listing}");
    assert!(listing.contains("essid=Existing") && listing.contains("essid='New Net'"), "{listing}");
    let mut fid = rpc_fid(&mut restarted);
    assert_eq!(rpc_call(&mut restarted, &mut fid, &start_req("New Net")), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut restarted, &mut fid, b"read")).1, "replaced-secret");
    let mut fid = rpc_fid(&mut restarted);
    assert_eq!(rpc_call(&mut restarted, &mut fid, &start_req("Existing")), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut restarted, &mut fid, b"read")).1, "existingpw");

    // Wrong passphrase leaves the ring and vault untouched.
    let mut wrong = new_fs(&shared, false);
    let raw_before = shared.files.borrow().get("/v/keys").cloned().unwrap();
    assert!(wrong.unlock_vault("/v/keys", b"wrong").is_err());
    assert!(wrong.ring().is_empty());
    assert_eq!(shared.files.borrow().get("/v/keys").cloned().unwrap(), raw_before);

    // Forget rewrites the vault; a fresh unlock no longer has the forgotten key.
    let del = format!("delkey proto=pass service=wifi essid={}\n", quote("Existing"));
    ctl_write(&mut restarted, &del).unwrap();
    let raw = shared.files.borrow().get("/v/keys").cloned().unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("existingpw"));

    let mut after_forget = new_fs(&shared, false);
    assert_eq!(after_forget.unlock_vault("/v/keys", b"vault-pass").unwrap(), 2);
    let listing = ctl_list(&mut after_forget);
    assert!(!listing.contains("essid=Existing"), "{listing}");
    assert!(listing.contains("essid='New Net'") && listing.contains("proto=mesh_ca"), "{listing}");
    let mut fid = rpc_fid(&mut after_forget);
    let missing = rpc_call(&mut after_forget, &mut fid, &start_req("Existing"));
    let missing = String::from_utf8_lossy(&missing);
    assert!(missing.starts_with("needkey ") || missing.starts_with("error "), "{missing}");
    let mut fid = rpc_fid(&mut after_forget);
    assert_eq!(rpc_call(&mut after_forget, &mut fid, &start_req("New Net")), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut after_forget, &mut fid, b"read")).1, "replaced-secret");

    // Forget the last Wi-Fi key; mesh line remains sealed and restores.
    let del = format!("delkey proto=pass service=wifi essid={}\n", quote("New Net"));
    ctl_write(&mut after_forget, &del).unwrap();
    let mut final_fs = new_fs(&shared, false);
    assert_eq!(final_fs.unlock_vault("/v/keys", b"vault-pass").unwrap(), 1);
    let listing = ctl_list(&mut final_fs);
    assert!(listing.contains("proto=mesh_ca") && !listing.contains("service=wifi"), "{listing}");
}

#[test]
fn vault_rejects_invalid_wifi_lines_and_keeps_existing_validation() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let legacy = seal_vault("key proto=pass user=alice !password=x\n", "pw");
    shared.files.borrow_mut().insert("/v/legacy".into(), legacy);
    let err = fs.unlock_vault("/v/legacy", b"pw").unwrap_err();
    assert!(err.contains("only mesh keys"), "{err}");
    assert_eq!(fs.ring().keys().len(), 0);

    for (name, lines) in [
        (
            "missing-password",
            "key proto=pass service=wifi essid=A user=wifi\n".to_string(),
        ),
        (
            "control",
            "key proto=pass service=wifi essid='a\tb' user=wifi !password=x\n".to_string(),
        ),
        (
            "duplicate",
            "key proto=pass service=wifi essid=A essid=B user=wifi !password=x\n".to_string(),
        ),
    ] {
        let bytes = seal_vault(&lines, "pw");
        shared.files.borrow_mut().insert(format!("/v/{name}"), bytes);
        let err = fs.unlock_vault(&format!("/v/{name}"), b"pw").unwrap_err();
        assert!(err.contains("wifi"), "{name}: {err}");
        assert!(!err.contains("password=x"), "{name}: leaked secret: {err}");
        assert_eq!(fs.ring().keys().len(), 0, "{name}: nothing loads");
    }
}

#[test]
fn ctl_unlock_verb_sets_up_vault_rewrite_as_well() {
    let shared = Shared::default();
    shared
        .files
        .borrow_mut()
        .insert("/v/ctl".into(), seal_vault("", "passphrase"));
    let mut fs = new_fs(&shared, false);
    ctl_write(&mut fs, "unlock vault=/v/ctl !passphrase=passphrase\n").unwrap();
    ctl_write(&mut fs, &wifi_line("Ctl Net", "ctl-secret")).unwrap();
    let mut fresh = new_fs(&shared, false);
    assert_eq!(fresh.unlock_vault("/v/ctl", b"passphrase").unwrap(), 1);
    let mut fid = rpc_fid(&mut fresh);
    assert_eq!(rpc_call(&mut fresh, &mut fid, &start_req("Ctl Net")), b"ok");
    assert_eq!(parse_read_reply(&rpc_call(&mut fresh, &mut fid, b"read")).1, "ctl-secret");
}

struct Duplex {
    in_buf: Vec<u8>,
    pos: usize,
    out_buf: Vec<u8>,
}

impl Duplex {
    fn from_msgs(msgs: &[Msg]) -> Self {
        let mut in_buf = Vec::new();
        for m in msgs {
            write_message(&mut in_buf, &m.to_vec().unwrap()).unwrap();
        }
        Self { in_buf, pos: 0, out_buf: Vec::new() }
    }
    fn replies(&self) -> Vec<Msg> {
        let mut cur = &self.out_buf[..];
        let mut out = Vec::new();
        while let Some(raw) = read_message(&mut cur, 16384).unwrap() {
            let (m, _) = Msg::decode(&raw).unwrap();
            out.push(m);
        }
        out
    }
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rem = &self.in_buf[self.pos..];
        let n = rem.len().min(buf.len());
        buf[..n].copy_from_slice(&rem[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.out_buf.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn wifi_tuple_over_real_ninep_serve_masks_and_retrieves() {
    let shared = Shared::default();
    let mut fs = new_fs(&shared, false);
    let secret = "ninep secret";
    let line = wifi_line("NineP Net", secret).into_bytes();
    let reqs = vec![
        Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION.to_vec() },
        Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: vec![],
        },
        Msg::Twalk {
            tag: 2,
            fid: 1,
            newfid: 2,
            wname: vec![b"factotum".to_vec(), b"ctl".to_vec()],
        },
        Msg::Topen { tag: 3, fid: 2, mode: ORDWR },
        Msg::Twrite { tag: 4, fid: 2, offset: 0, data: line },
        Msg::Tread { tag: 5, fid: 2, offset: 0, count: 4096 },
        Msg::Twalk {
            tag: 6,
            fid: 1,
            newfid: 3,
            wname: vec![b"factotum".to_vec(), b"rpc".to_vec()],
        },
        Msg::Topen { tag: 7, fid: 3, mode: ORDWR },
        Msg::Twrite {
            tag: 8,
            fid: 3,
            offset: 0,
            data: b"start proto=pass service=wifi essid='NineP Net' user=wifi".to_vec(),
        },
        Msg::Tread { tag: 9, fid: 3, offset: 0, count: 4096 },
        Msg::Twrite { tag: 10, fid: 3, offset: 0, data: b"read".to_vec() },
        Msg::Tread { tag: 11, fid: 3, offset: 0, count: 4096 },
    ];
    let mut conn = Duplex::from_msgs(&reqs);
    serve(&mut conn, &mut fs).expect("9P serve");
    let replies = conn.replies();

    assert!(matches!(&replies[4], Msg::Rwrite { .. }));
    let Msg::Rread { data: ctl_data, .. } = &replies[5] else { panic!("expected ctl Rread") };
    let ctl_text = String::from_utf8_lossy(ctl_data);
    assert_eq!(ctl_text, quoted_ctl_line("NineP Net"), "ctl line exact");
    assert!(ctl_text.contains("!password?") && !ctl_text.contains(secret));

    let Msg::Rread { data: start_data, .. } = &replies[9] else { panic!("expected start Rread") };
    assert_eq!(start_data.as_slice(), b"ok");
    let Msg::Rread { data: secret_data, .. } = &replies[11] else { panic!("expected read Rread") };
    let (user, got) = parse_read_reply(secret_data);
    assert_eq!(user, "wifi");
    assert_eq!(got, secret);
}
