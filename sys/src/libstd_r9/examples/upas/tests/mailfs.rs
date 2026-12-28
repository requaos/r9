//! Host tests: the `/mail/fs` 9P2000 tree over `mbox` mailboxes.

use std::io::{self, Read, Write};

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid,
};
use ds::idset64::IdSet64;
use r9_9p::{Msg, NOFID, Server, Stat, serve};
use r9_rbac::{
    DecodedPolicy, PRIN_FLAG_HAS_EXPLICIT_ROLES, PermMask, PolicyTables, PrincipalRecord,
    ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry, SigningParams,
    encode_signed_policy,
};
use upas::mailfs::{Caller, MailFs, default_principal};

#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.inbox.len() - self.at);
        buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outbox.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn wire(requests: &[Msg]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for request in requests {
        bytes.extend_from_slice(&request.to_vec().expect("request encodes"));
    }
    bytes
}

fn talk(fs: &mut MailFs, requests: &[Msg]) -> Vec<Msg> {
    let mut conn = Duplex { inbox: wire(requests), ..Duplex::default() };
    serve(&mut conn, fs).expect("the conversation ends cleanly");
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn version(tag: u16) -> Msg {
    Msg::Tversion { tag, msize: 8216, version: b"9P2000".to_vec() }
}

fn attach_as(tag: u16, fid: u32, uname: &str) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: uname.as_bytes().to_vec(), aname: Vec::new() }
}

fn attach(tag: u16, fid: u32) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn open(tag: u16, fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag, fid, mode }
}

fn read(tag: u16, fid: u32, offset: i64, count: u32) -> Msg {
    Msg::Tread { tag, fid, offset, count }
}

fn write(tag: u16, fid: u32, data: &str) -> Msg {
    Msg::Twrite { tag, fid, offset: 0, data: data.as_bytes().to_vec() }
}

fn rread(reply: &Msg) -> Vec<u8> {
    match reply {
        Msg::Rread { data, .. } => data.clone(),
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn stat_names(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (stat, took) = Stat::decode(rest).expect("a whole stat record");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        rest = &rest[took..];
    }
    names
}

fn read_file(fs: &mut MailFs, path: &[&str]) -> Vec<u8> {
    let replies = talk(
        fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, path),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert!(replies.len() == 5, "{replies:?}");
    rread(&replies[4])
}

// `assert!` with a message requires the macro's own syntax; keep a helper.

fn simple_mbox() -> Vec<u8> {
    let first = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: hello\r\n\
Date: Mon, 2 Jan 2006 15:04:05 -0700\r\n\
Message-ID: <one@example.com>\r\n\
\r\n\
first body\r\n";
    let second = b"From: Carol <carol@example.com>\r\n\
To: dave@example.com\r\n\
Subject: mime message\r\n\
Date: Tue, 3 Jan 2006 10:00:00 +0000\r\n\
Content-Type: multipart/mixed; boundary=outer\r\n\
\r\n\
--outer\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\naGVsbG8gcGFydA==\r\n\
--outer\r\n\
Content-Type: text/html\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n<p>hi=20there</p>\r\n\
--outer--\r\n";
    let mut mbox = Vec::new();
    mbox.extend_from_slice(b"From alice@example.com Mon Jan  2 15:04:05 2006\n");
    mbox.extend_from_slice(first);
    mbox.extend_from_slice(b"From carol@example.com Tue Jan  3 10:00:00 2006\n");
    mbox.extend_from_slice(second);
    mbox
}

#[test]
fn the_mailbox_tree_lists_messages_and_their_files() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            attach(2, 9),
            open(3, 0, r9_9p::OREAD),
            read(4, 0, 0, 8192),
            walk(5, 9, 1, &["mbox"]),
            open(6, 1, r9_9p::OREAD),
            read(7, 1, 0, 8192),
            walk(8, 9, 2, &["mbox", "2"]),
            open(9, 2, r9_9p::OREAD),
            read(10, 2, 0, 8192),
        ],
    );
    assert_eq!(stat_names(&rread(&replies[4])), vec![String::from("mbox")]);
    let mbox_names = stat_names(&rread(&replies[7]));
    assert!(mbox_names.contains(&String::from("ctl")), "{mbox_names:?}");
    assert!(mbox_names.contains(&String::from("1")), "{mbox_names:?}");
    assert!(mbox_names.contains(&String::from("2")), "{mbox_names:?}");
    let message_files = stat_names(&rread(&replies[10]));
    for want in [
        "header",
        "body",
        "raw",
        "rawheader",
        "rawbody",
        "info",
        "subject",
        "from",
        "to",
        "date",
        "unixheader",
        "1",
        "2",
    ] {
        assert!(message_files.contains(&String::from(want)), "{message_files:?}");
    }
}

#[test]
fn message_files_carry_the_parsed_and_raw_message() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    assert_eq!(read_file(&mut fs, &["mbox", "1", "subject"]), b"hello");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "from"]), b"Alice <alice@example.com>");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "to"]), b"Bob <bob@example.com>");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "date"]), b"Mon, 2 Jan 2006 15:04:05 -0700");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "body"]), b"first body\r\n");
    let header = String::from_utf8(read_file(&mut fs, &["mbox", "1", "header"])).unwrap();
    assert!(header.contains("Subject: hello"));
    assert!(header.ends_with("\n\n"), "{header:?}");
    let raw_header = read_file(&mut fs, &["mbox", "1", "rawheader"]);
    assert!(raw_header.starts_with(b"From: Alice"));
    assert!(raw_header.ends_with(b"\r\n\r\n"));
    assert_eq!(read_file(&mut fs, &["mbox", "1", "rawbody"]), b"first body\r\n");
    let raw = read_file(&mut fs, &["mbox", "1", "raw"]);
    assert_eq!(&raw[..7], b"From: A");
    assert!(raw.ends_with(b"first body\r\n"));
    let info = String::from_utf8(read_file(&mut fs, &["mbox", "1", "info"])).unwrap();
    assert!(info.contains("hello"), "{info}");
    let unix = String::from_utf8(read_file(&mut fs, &["mbox", "1", "unixheader"])).unwrap();
    assert!(unix.starts_with("From Alice <alice@example.com>"), "{unix}");
}

#[test]
fn multipart_parts_are_directories_with_decoded_bodies() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    assert_eq!(read_file(&mut fs, &["mbox", "2", "body"]), b"hello part");
    assert_eq!(read_file(&mut fs, &["mbox", "2", "1", "body"]), b"hello part");
    assert_eq!(read_file(&mut fs, &["mbox", "2", "2", "body"]), b"<p>hi there</p>");
    let part_header = String::from_utf8(read_file(&mut fs, &["mbox", "2", "1", "header"])).unwrap();
    assert!(part_header.contains("Content-Type: text/plain"), "{part_header}");
    let part_raw = read_file(&mut fs, &["mbox", "2", "1", "raw"]);
    assert!(part_raw.starts_with(b"Content-Type: text/plain"));
}

#[test]
fn nested_multipart_directories_recurse() {
    let inner = "Content-Type: multipart/alternative; boundary=inner\r\n\r\n\
                 --inner\r\nContent-Type: text/plain\r\n\r\nnested plain\r\n\
                 --inner\r\nContent-Type: text/html\r\n\r\n<b>nested</b>\r\n\
                 --inner--\r\n";
    let mbox = format!(
        "From: a@b\nSubject: nested\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n\
         --outer\r\nContent-Type: multipart/alternative; boundary=inner\r\n\r\n{inner}\r\n\
         --outer--\r\n"
    );
    let mut fs = MailFs::with_mbox(mbox.as_bytes());
    assert_eq!(read_file(&mut fs, &["mbox", "1", "body"]), b"nested plain");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "1", "1", "body"]), b"nested plain");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "1", "2", "body"]), b"<b>nested</b>");
}

#[test]
fn ctl_deletes_closes_opens_and_reports_status() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            read(4, 1, 0, 128),
            write(5, 1, "delete 1\n"),
        ],
    );
    assert_eq!(rread(&replies[4]), b"mbox 2\n".to_vec());
    assert_eq!(fs.mailbox.messages.len(), 1);
    assert_eq!(fs.mailbox.message(0).unwrap().subject().as_deref(), Some("mime message"));

    let dir = std::env::temp_dir();
    let path = dir.join(format!("upas-mbox-{}.txt", std::process::id()));
    std::fs::write(&path, &mbox).unwrap();
    let open_line = format!("close\nopen {}\n", path.display());
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, &open_line),
            write(5, 1, "delete 9\n"),
        ],
    );
    assert!(matches!(replies[4], Msg::Rwrite { .. }));
    assert!(matches!(&replies[5], Msg::Rerror { .. }));
    assert_eq!(fs.mailbox.messages.len(), 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn removing_a_message_directory_drops_it() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "2"]),
            Msg::Tremove { tag: 3, fid: 1 },
            walk(4, 0, 2, &["mbox"]),
            open(5, 2, r9_9p::OREAD),
            read(6, 2, 0, 8192),
        ],
    );
    assert!(matches!(replies[3], Msg::Rremove { .. }));
    assert_eq!(fs.mailbox.messages.len(), 1);
    let names = stat_names(&rread(&replies[6]));
    assert!(!names.contains(&String::from("2")), "{names:?}");
}

#[test]
fn malformed_and_empty_mailboxes_are_safe() {
    let mut fs = MailFs::with_mbox(b"");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert_eq!(stat_names(&rread(&replies[4])), vec![String::from("ctl")]);

    let mut fs = MailFs::with_mbox(b"From x\nContent-Type: multipart/mixed; boundary=b\n\n--b\n");
    assert!(!fs.mailbox.messages.is_empty());
    let _ = read_file(&mut fs, &["mbox", "1", "body"]);
    let _ = read_file(&mut fs, &["mbox", "1", "header"]);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "1"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert!(!stat_names(&rread(&replies[4])).is_empty());
}

#[test]
fn reading_a_directory_of_a_missing_message_is_an_error() {
    let mut fs = MailFs::with_mbox(&simple_mbox());
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox"]),
            walk(3, 1, 2, &["9"]),
            Msg::Tstat { tag: 4, fid: 0 },
        ],
    );
    assert!(matches!(&replies[3], Msg::Rerror { .. }));
    assert!(matches!(replies[4], Msg::Rstat { .. }));
}

const DOMAIN_NAME: &str = "upas.test";
const DIRECTORY_BODY: &[u8] =
    b"1002:curly::\n1003:moe::\n1005:eve::\n2147488308:guest::\n";
const SEED: [u8; 32] = [0x42; 32];

fn root_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN_NAME),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn scope(id: u16, parent: u16, path: &str, domain_hash: &[u8; 16]) -> ScopeRecord {
    ScopeRecord {
        scope_id: id,
        parent_scope_id: parent,
        canon_path: String::from(path),
        path_hash64: r9_rbac::wire::scope_path_hash64(domain_hash, path),
        scope_mode: ScopeMode::ExplicitAcl,
        stateless_epoch: 1,
        flags: 0,
    }
}

fn rule(scope_id: u16, role_id: u16, allow: PermMask) -> ScopeRuleEntry {
    ScopeRuleEntry { scope_id, role_id, allow, guard_deny: PermMask::EMPTY }
}

fn mail_policy_tables(curly_read: bool, curly_write: bool) -> PolicyTables {
    let root = root_pin();
    let domain_hash = root.domain.0;
    let mut rules =
        vec![rule(0, 1, PermMask::WALK), rule(1, 1, PermMask::WALK), rule(2, 1, PermMask::WALK)];
    let mut curly = PermMask::WALK;
    if curly_read {
        curly = curly.union(PermMask::READ).union(PermMask::STAT);
    }
    if curly_write {
        curly = curly.union(PermMask::WRITE);
    }
    rules.push(rule(3, 1, curly));
    for scope_id in 0..=2 {
        let guest = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        rules.push(rule(scope_id, 2, guest));
        rules.push(rule(scope_id, 3, guest));
    }
    rules.sort_by_key(|entry| (entry.scope_id, entry.role_id));

    let principal = |slot: u16, origin: u64, mapped: u64, roles: Vec<u16>| PrincipalRecord {
        provider_slot: slot,
        flags: PRIN_FLAG_HAS_EXPLICIT_ROLES,
        uid: uid(origin),
        mapped_uid: uid(mapped),
        projected_groups: IdSet64::new(),
        active_roles: roles,
        overrides: Vec::new(),
    };
    let mut principals = vec![
        principal(0, 1002, 1002, vec![1]),
        principal(0, 1003, 1003, vec![2]),
        principal(0, 1005, 1005, vec![2]),
        principal(1, 7001, 2147488308, vec![2]),
    ];
    principals.sort_by_key(|principal| (principal.provider_slot, principal.uid.get()));

    let providers = vec![
        ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: domain_hash,
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 0,
        },
        ProviderRecord {
            provider_slot: 1,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: [7u8; 16],
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: vec![2],
            max_crl_staleness_sec: 0,
        },
    ];

    PolicyTables {
        domain_hash,
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        anon_role: Some(3),
        providers,
        claims: Vec::new(),
        scopes: vec![
            scope(0, 0, "/", &domain_hash),
            scope(1, 0, "/mail", &domain_hash),
            scope(2, 1, "/mail/fs", &domain_hash),
            scope(3, 2, "/mail/fs/mbox", &domain_hash),
        ],
        scope_role_rules: rules,
        principals,
        projections: Vec::new(),
        quota: QuotaPolicy::default(),
    }
}

fn mail_policy(seq: u64, curly_read: bool, curly_write: bool) -> DecodedPolicy {
    let root = root_pin();
    let domain_hash = root.domain.0;
    let directory_sig = directory::sign(&root, 1, DIRECTORY_BODY, &SEED).unwrap();
    let verified =
        VerifiedDirectory::verify(&directory_sig, DIRECTORY_BODY, &root, 1).unwrap();
    let tables = mail_policy_tables(curly_read, curly_write);
    let params = SigningParams {
        issuer_kid: root.key.kid.get(),
        flags: 0,
        policy_seq: seq,
        issued_epoch: 1,
        min_valid_epoch: 1,
    };
    let image = encode_signed_policy(&DalekEd25519, &SEED, &tables, &verified, &params)
        .expect("canonical policy encodes");
    r9_rbac::decode_and_verify(
        &DalekEd25519,
        &image,
        &domain_hash,
        seq,
        1,
        &root,
        &verified,
    )
    .expect("canonical policy verifies")
}

fn rpc(server: &mut Server<MailFs>, fs: &mut MailFs, message: Msg) -> Msg {
    server.handle(message, fs)
}

#[test]
fn rbac_authorizes_mailbox_read_and_delete() {
    let mut fs =
        MailFs::with_mbox_rbac(&simple_mbox(), mail_policy(1, true, true), default_principal);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach_as(1, 0, "curly"),
            walk(2, 0, 1, &["mbox", "1", "body"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert_eq!(rread(&replies[4]), b"first body\r\n");
    assert_eq!(fs.policy_generation(), Some(1));

    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach_as(1, 0, "curly"),
            walk(2, 0, 1, &["mbox", "1"]),
            Msg::Tremove { tag: 3, fid: 1 },
        ],
    );
    assert!(matches!(replies[3], Msg::Rremove { .. }));
    assert_eq!(fs.mailbox.messages.len(), 1);

    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach_as(1, 0, "curly"),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "delete 1\n"),
        ],
    );
    assert!(matches!(replies[4], Msg::Rwrite { .. }));
    assert!(fs.mailbox.messages.is_empty());
}

#[test]
fn rbac_denies_unauthorized_native_federated_and_anonymous() {
    let mut fs =
        MailFs::with_mbox_rbac(&simple_mbox(), mail_policy(1, true, true), default_principal);
    for (tag, uname) in [(2u16, "moe"), (2, "eve"), (2, "anonymous"), (2, "federated:1:7001")]
    {
        let replies =
            talk(&mut fs, &[version(0), attach_as(1, 0, uname), walk(tag, 0, 1, &["mbox"])]);
        assert!(
            matches!(&replies[2], Msg::Rerror { ename, .. } if ename == b"permission denied"),
            "{uname}: {replies:?}"
        );
    }

    for uname in ["moe", "eve", "anonymous"] {
        let replies = talk(
            &mut fs,
            &[version(0), attach_as(1, 0, uname), open(2, 0, r9_9p::OREAD), read(3, 0, 0, 8192)],
        );
        assert!(rread(&replies[3]).is_empty(), "{uname} sees a hidden mailbox");
    }
}

#[test]
fn rbac_reload_demotes_an_open_body_fid() {
    let mut fs =
        MailFs::with_mbox_rbac(&simple_mbox(), mail_policy(1, true, true), default_principal);
    let mut server = Server::new();
    assert!(matches!(rpc(&mut server, &mut fs, version(0)), Msg::Rversion { .. }));
    assert!(matches!(rpc(&mut server, &mut fs, attach_as(1, 0, "curly")), Msg::Rattach { .. }));
    assert!(matches!(
        rpc(&mut server, &mut fs, walk(2, 0, 1, &["mbox", "1", "body"])),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(rpc(&mut server, &mut fs, open(3, 1, r9_9p::OREAD)), Msg::Ropen { .. }));
    assert_eq!(rread(&rpc(&mut server, &mut fs, read(4, 1, 0, 8192))), b"first body\r\n");

    assert_eq!(fs.reload_policy(mail_policy(2, false, false)).expect("policy reload"), 2);
    assert!(matches!(
        &rpc(&mut server, &mut fs, read(5, 1, 0, 8192)),
        Msg::Rerror { ename, .. } if ename == b"permission denied"
    ));

    assert_eq!(fs.reload_policy(mail_policy(3, true, false)).expect("policy reload"), 3);
    assert_eq!(rread(&rpc(&mut server, &mut fs, read(6, 1, 0, 8192))), b"first body\r\n");
}

#[test]
fn ctl_open_blocks_path_traversal_and_rbac_enforces_open_and_principals() {
    assert_eq!(
        default_principal(b"native:2147488308"),
        Caller::User { provider_slot: 0, uid: uid(2_147_488_308) },
        "full-width numeric UIDs are native identities, not partitioned"
    );
    assert_eq!(
        default_principal(b"federated:1:4294967297"),
        Caller::User { provider_slot: 1, uid: uid(4_294_967_297) },
        "federated identities carry explicit provider slot and full-width UID"
    );
    for malformed in [
        &b"federated:2147488308:0"[..],
        &b"federated:1:notanumber"[..],
        &b"federated:0:7001"[..],
        &b"native:0"[..],
        &b"uid:01"[..],
    ] {
        assert_eq!(
            default_principal(malformed),
            Caller::Anonymous,
            "malformed identity {malformed:?} must fail closed to anonymous"
        );
    }

    // 1. Path traversal in ctl open is refused even without RBAC.
    let mut fs = MailFs::with_mbox(&simple_mbox());
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "open ../etc/passwd\n"),
        ],
    );
    assert!(matches!(&replies[4], Msg::Rerror { .. }), "traversal must be refused: {:?}", replies[4]);

    // 2. Walking .. from mbox returns to root (lists "mbox", not "ctl").
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", ".."]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert_eq!(stat_names(&rread(&replies[4])), vec![String::from("mbox")]);

    // 3. Under RBAC, ORDWR on ctl requires BOTH READ and WRITE (write-only curly must be denied).
    let mut rbac_fs =
        MailFs::with_mbox_rbac(&simple_mbox(), mail_policy(1, false, true), default_principal);
    let replies = talk(
        &mut rbac_fs,
        &[
            version(0),
            attach_as(1, 0, "curly"),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
        ],
    );
    assert!(
        matches!(&replies[3], Msg::Rerror { ename, .. } if ename == b"permission denied"),
        "ORDWR without READ permission must be denied: {:?}",
        replies[3]
    );

    // 4. Under RBAC, ctl open cannot load an arbitrary host file outside allowed scopes.
    let mut rbac_fs =
        MailFs::with_mbox_rbac(&simple_mbox(), mail_policy(1, true, true), default_principal);
    let tmp = std::env::temp_dir().join(format!("upas-rbac-escape-{}.mbox", std::process::id()));
    std::fs::write(&tmp, simple_mbox()).unwrap();
    let cmd = format!("open {}\n", tmp.display());
    let replies = talk(
        &mut rbac_fs,
        &[
            version(0),
            attach_as(1, 0, "curly"),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::OWRITE),
            write(4, 1, &cmd),
        ],
    );
    let _ = std::fs::remove_file(&tmp);
    assert!(
        matches!(&replies[4], Msg::Rerror { ename, .. } if ename == b"permission denied"),
        "ctl open to unauthorized host path must be denied under RBAC: {:?}",
        replies[4]
    );
}


#[test]
fn legacy_rbac_images_and_old_labels_are_rejected_without_fallback() {
    let root = root_pin();
    let domain_hash = root.domain.0;
    let directory_sig = directory::sign(&root, 1, DIRECTORY_BODY, &SEED).unwrap();
    let verified =
        VerifiedDirectory::verify(&directory_sig, DIRECTORY_BODY, &root, 1).unwrap();
    let image = encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &mail_policy_tables(true, true),
        &verified,
        &SigningParams {
            issuer_kid: root.key.kid.get(),
            flags: 0,
            policy_seq: 1,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .unwrap();
    let decode = |bytes: &[u8]| {
        r9_rbac::decode_and_verify(&DalekEd25519, bytes, &domain_hash, 1, 1, &root, &verified)
    };
    assert!(decode(&image).is_ok());
    let mut old_magic = image.clone();
    old_magic[..8].copy_from_slice(b"R9RBAC01");
    assert!(decode(&old_magic).is_err());
    let mut old_version = image.clone();
    old_version[8..10].copy_from_slice(&2u16.to_le_bytes());
    assert!(decode(&old_version).is_err());
    let mut old_label = image.clone();
    let magic_at = old_label.windows(8).position(|window| window == b"R9GROUP\0").unwrap();
    old_label[magic_at..magic_at + 8].copy_from_slice(b"R9GROUP1");
    assert!(decode(&old_label).is_err());
}
